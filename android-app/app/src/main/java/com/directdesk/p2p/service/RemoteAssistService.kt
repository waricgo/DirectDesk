package com.directdesk.p2p.service

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.content.Context
import android.graphics.Path
import android.graphics.Rect
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.DisplayMetrics
import android.view.View
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import android.view.accessibility.AccessibilityWindowInfo
import java.util.ArrayDeque

/**
 * Pure-JVM text editing logic for [RemoteAssistService] so every insertion,
 * deletion, surrogate-pair, hint-text, and cursor-movement rule can be unit-tested
 * without Android framework dependencies.
 */
object AccessibilityTextEditor {

    fun computeInsert(
        current: String,
        isHint: Boolean,
        selStart: Int,
        selEnd: Int,
        cursorAtStart: Boolean,
        inserted: String,
    ): Pair<String, Int> {
        val base = if (isHint) "" else current
        if (inserted.isEmpty()) {
            val pos = when {
                selStart in 1..base.length -> selStart
                selStart == 0 && cursorAtStart -> 0
                else -> base.length
            }
            return base to pos
        }
        if (selStart >= 0 && selEnd > selStart && selEnd <= base.length) {
            val next = base.substring(0, selStart) + inserted + base.substring(selEnd)
            return next to (selStart + inserted.length)
        }
        if (selStart in 1..base.length || (selStart == 0 && cursorAtStart)) {
            val next = base.substring(0, selStart) + inserted + base.substring(selStart)
            return next to (selStart + inserted.length)
        }
        val next = base + inserted
        return next to next.length
    }

    fun computeDelete(
        current: String,
        isHint: Boolean,
        selStart: Int,
        selEnd: Int,
        cursorAtStart: Boolean,
        forward: Boolean,
        clearAll: Boolean,
    ): Pair<String, Int>? {
        if (isHint || current.isEmpty()) return null
        if (clearAll) return "" to 0
        if (selStart >= 0 && selEnd > selStart && selEnd <= current.length) {
            return current.removeRange(selStart, selEnd) to selStart
        }
        if (!forward) {
            if (selStart == 0 && cursorAtStart) return null
            val pos = if (selStart in 1..current.length) selStart else current.length
            val delStart = Character.offsetByCodePoints(current, pos, -1)
            return current.removeRange(delStart, pos) to delStart
        } else {
            val pos = if (selStart in 0 until current.length && (selStart > 0 || cursorAtStart)) {
                selStart
            } else {
                return null
            }
            val delEnd = Character.offsetByCodePoints(current, pos, 1)
            return current.removeRange(pos, delEnd) to pos
        }
    }

    fun computeCursorMove(
        current: String,
        isHint: Boolean,
        selStart: Int,
        selEnd: Int,
        cursorAtStart: Boolean,
        moveLeft: Boolean,
    ): Int? {
        if (isHint || current.isEmpty()) return null
        val pos = when {
            selStart in 1..current.length -> selStart
            selStart == 0 && cursorAtStart -> 0
            else -> current.length
        }
        return if (moveLeft) {
            if (pos <= 0) null else Character.offsetByCodePoints(current, pos, -1)
        } else {
            if (pos >= current.length) null else Character.offsetByCodePoints(current, pos, 1)
        }
    }
}

class RemoteAssistService : AccessibilityService() {

    private val mainHandler = Handler(Looper.getMainLooper())
    private val gestureQueue = ArrayDeque<Pair<GestureDescription, Long>>()
    private var gestureInFlight = false
    private var watchdogRunnable: Runnable? = null

    @Volatile
    private var cursorAtStartByUser = false

    override fun onServiceConnected() {
        super.onServiceConnected()
        instance = this
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        // Not needed continuously; we inspect active window on demand
    }

    override fun onInterrupt() {
        // no-op
    }

    override fun onDestroy() {
        super.onDestroy()
        watchdogRunnable?.let { mainHandler.removeCallbacks(it) }
        watchdogRunnable = null
        gestureQueue.clear()
        gestureInFlight = false
        if (instance === this) instance = null
    }

    private fun getRealDisplaySize(): Pair<Int, Int> {
        try {
            val wm = getSystemService(Context.WINDOW_SERVICE) as? WindowManager
            if (wm != null) {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    val bounds = wm.maximumWindowMetrics.bounds
                    return bounds.width().coerceAtLeast(1) to bounds.height().coerceAtLeast(1)
                } else {
                    val dm = DisplayMetrics()
                    @Suppress("DEPRECATION")
                    wm.defaultDisplay.getRealMetrics(dm)
                    return dm.widthPixels.coerceAtLeast(1) to dm.heightPixels.coerceAtLeast(1)
                }
            }
        } catch (_: Exception) {
        }
        val dm = resources.displayMetrics
        return dm.widthPixels.coerceAtLeast(1) to dm.heightPixels.coerceAtLeast(1)
    }

    private fun enqueueGesture(gesture: GestureDescription, durationMs: Long) {
        mainHandler.post {
            while (gestureQueue.size >= 8) {
                gestureQueue.removeFirst()
            }
            gestureQueue.addLast(gesture to durationMs)
            drainGestureQueue()
        }
    }

    private fun drainGestureQueue() {
        if (gestureInFlight) return
        val next = gestureQueue.pollFirst() ?: return
        val (gesture, durMs) = next
        gestureInFlight = true

        val watchdog = Runnable {
            watchdogRunnable = null
            gestureInFlight = false
            drainGestureQueue()
        }
        watchdogRunnable = watchdog
        mainHandler.postDelayed(watchdog, durMs + 450L)

        val accepted = dispatchGesture(
            gesture,
            object : GestureResultCallback() {
                override fun onCompleted(gestureDescription: GestureDescription?) {
                    finishGesture(watchdog)
                }

                override fun onCancelled(gestureDescription: GestureDescription?) {
                    finishGesture(watchdog)
                }
            },
            mainHandler,
        )
        if (!accepted) {
            finishGesture(watchdog)
        }
    }

    private fun finishGesture(watchdog: Runnable) {
        if (watchdogRunnable === watchdog) {
            mainHandler.removeCallbacks(watchdog)
            watchdogRunnable = null
        }
        gestureInFlight = false
        drainGestureQueue()
    }

    fun performTap(xNorm: Double, yNorm: Double, durationMs: Long = 85L) {
        if (!xNorm.isFinite() || !yNorm.isFinite()) return
        cursorAtStartByUser = false
        val (realW, realH) = getRealDisplaySize()
        val maxX = (realW - 1).coerceAtLeast(0).toFloat()
        val maxY = (realH - 1).coerceAtLeast(0).toFloat()
        val minX = if (maxX >= 2f) 1f else 0f
        val minY = if (maxY >= 2f) 1f else 0f
        val x = (xNorm.coerceIn(0.0, 1.0) * realW).toFloat().coerceIn(minX, maxX.coerceAtLeast(minX))
        val y = (yNorm.coerceIn(0.0, 1.0) * realH).toFloat().coerceIn(minY, maxY.coerceAtLeast(minY))

        // Android blocks synthetic dispatchGesture taps over TYPE_INPUT_METHOD windows;
        // hit-test interactive IME nodes and invoke ACTION_CLICK directly.
        if (tryClickInImeWindow(x.toInt(), y.toInt())) {
            return
        }

        val dur = durationMs.coerceIn(60L, 1200L)
        val path = Path().apply { moveTo(x, y) }
        val stroke = GestureDescription.StrokeDescription(path, 0L, dur)
        val gesture = GestureDescription.Builder().addStroke(stroke).build()
        enqueueGesture(gesture, dur)
    }

    fun performSwipe(
        x1Norm: Double,
        y1Norm: Double,
        x2Norm: Double,
        y2Norm: Double,
        durationMs: Long = 220L,
    ) {
        if (!x1Norm.isFinite() || !y1Norm.isFinite() || !x2Norm.isFinite() || !y2Norm.isFinite()) return
        val (realW, realH) = getRealDisplaySize()
        val maxX = (realW - 1).coerceAtLeast(0).toFloat()
        val maxY = (realH - 1).coerceAtLeast(0).toFloat()
        val minX = if (maxX >= 2f) 1f else 0f
        val minY = if (maxY >= 2f) 1f else 0f
        val x1 = (x1Norm.coerceIn(0.0, 1.0) * realW).toFloat().coerceIn(minX, maxX.coerceAtLeast(minX))
        val y1 = (y1Norm.coerceIn(0.0, 1.0) * realH).toFloat().coerceIn(minY, maxY.coerceAtLeast(minY))
        val x2 = (x2Norm.coerceIn(0.0, 1.0) * realW).toFloat().coerceIn(minX, maxX.coerceAtLeast(minX))
        val y2 = (y2Norm.coerceIn(0.0, 1.0) * realH).toFloat().coerceIn(minY, maxY.coerceAtLeast(minY))
        val dur = durationMs.coerceIn(80L, 1500L)
        val path = Path().apply {
            moveTo(x1, y1)
            lineTo(x2, y2)
        }
        val stroke = GestureDescription.StrokeDescription(path, 0L, dur)
        val gesture = GestureDescription.Builder().addStroke(stroke).build()
        enqueueGesture(gesture, dur)
    }

    fun performNavAction(action: String) {
        when (action) {
            "HOME" -> performGlobalAction(GLOBAL_ACTION_HOME)
            "BACK" -> performGlobalAction(GLOBAL_ACTION_BACK)
            "RECENTS" -> performGlobalAction(GLOBAL_ACTION_RECENTS)
            "NOTIFICATIONS" -> performGlobalAction(GLOBAL_ACTION_NOTIFICATIONS)
            "DPAD_UP" -> moveFocusOrClick(View.FOCUS_UP)
            "DPAD_DOWN" -> moveFocusOrClick(View.FOCUS_DOWN)
            "DPAD_LEFT" -> moveFocusOrClick(View.FOCUS_LEFT)
            "DPAD_RIGHT" -> moveFocusOrClick(View.FOCUS_RIGHT)
            "DPAD_CENTER" -> clickFocusedNode()
        }
    }

    private fun getInteractiveWindowsSafe(): List<AccessibilityWindowInfo> {
        return try {
            windows ?: emptyList()
        } catch (_: Exception) {
            emptyList()
        }
    }

    private fun tryClickInImeWindow(tapX: Int, tapY: Int): Boolean {
        val winBounds = Rect()
        for (win in getInteractiveWindowsSafe()) {
            if (win.type != AccessibilityWindowInfo.TYPE_INPUT_METHOD) continue
            win.getBoundsInScreen(winBounds)
            if (!winBounds.contains(tapX, tapY)) continue
            val root = win.root ?: continue
            val hit = findDeepestClickableAt(root, tapX, tapY, 0)?.node ?: continue
            if (hit.performAction(AccessibilityNodeInfo.ACTION_CLICK)) {
                return true
            }
        }
        return false
    }

    private data class HitCandidate(
        val node: AccessibilityNodeInfo,
        val depth: Int,
        val area: Long,
    )

    private fun isNodeClickable(node: AccessibilityNodeInfo): Boolean {
        if (node.isClickable) return true
        return node.actionList.any { it.id == AccessibilityNodeInfo.ACTION_CLICK }
    }

    private fun findDeepestClickableAt(
        node: AccessibilityNodeInfo,
        tapX: Int,
        tapY: Int,
        depth: Int,
    ): HitCandidate? {
        val bounds = Rect()
        node.getBoundsInScreen(bounds)
        if (!bounds.isEmpty && !bounds.contains(tapX, tapY)) {
            return null
        }

        var bestChild: HitCandidate? = null
        for (i in 0 until node.childCount) {
            val child = node.getChild(i) ?: continue
            if (!child.isVisibleToUser) continue
            val candidate = findDeepestClickableAt(child, tapX, tapY, depth + 1) ?: continue
            if (bestChild == null ||
                candidate.depth > bestChild.depth ||
                (candidate.depth == bestChild.depth && candidate.area < bestChild.area)
            ) {
                bestChild = candidate
            }
        }
        if (bestChild != null) return bestChild

        if (!bounds.isEmpty && bounds.contains(tapX, tapY) && isNodeClickable(node)) {
            val area = bounds.width().toLong() * bounds.height().toLong()
            return HitCandidate(node, depth, area)
        }
        return null
    }

    private fun findFocusedNodeWithImeFlag(): Pair<AccessibilityNodeInfo, Boolean>? {
        val allWindows = getInteractiveWindowsSafe()

        fun findFocusInWindow(win: AccessibilityWindowInfo): AccessibilityNodeInfo? {
            val root = win.root ?: return null
            return root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
                ?: root.findFocus(AccessibilityNodeInfo.FOCUS_ACCESSIBILITY)
        }

        // 1. Active/focused IME window first (e.g., D-pad navigating TV on-screen keyboard)
        for (win in allWindows) {
            if (win.type == AccessibilityWindowInfo.TYPE_INPUT_METHOD && (win.isFocused || win.isActive)) {
                findFocusInWindow(win)?.let { return it to true }
            }
        }
        // 2. Active/focused application or overlay windows
        for (win in allWindows) {
            if (win.type != AccessibilityWindowInfo.TYPE_INPUT_METHOD && (win.isFocused || win.isActive)) {
                findFocusInWindow(win)?.let { return it to false }
            }
        }
        // 3. Any remaining IME window holding focus
        for (win in allWindows) {
            if (win.type == AccessibilityWindowInfo.TYPE_INPUT_METHOD && !(win.isFocused || win.isActive)) {
                findFocusInWindow(win)?.let { return it to true }
            }
        }
        // 4. Any remaining interactive window holding focus
        for (win in allWindows) {
            if (win.type != AccessibilityWindowInfo.TYPE_INPUT_METHOD && !(win.isFocused || win.isActive)) {
                findFocusInWindow(win)?.let { return it to false }
            }
        }
        // 5. Fallback to rootInActiveWindow
        val root = rootInActiveWindow ?: return null
        val focused = root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
            ?: root.findFocus(AccessibilityNodeInfo.FOCUS_ACCESSIBILITY)
            ?: return null
        val isIme = try {
            focused.window?.type == AccessibilityWindowInfo.TYPE_INPUT_METHOD
        } catch (_: Exception) {
            false
        }
        return focused to isIme
    }

    private fun moveFocusOrClick(direction: Int) {
        val focusedPair = findFocusedNodeWithImeFlag()
        if (focusedPair == null && rootInActiveWindow == null && getInteractiveWindowsSafe().isEmpty()) {
            return
        }
        val focused = focusedPair?.first
        val isFromIme = focusedPair?.second == true

        // When inside a non-empty editable field (not an IME keyboard button),
        // Left/Right moves the text cursor instead of jumping TV focus away.
        if (focused != null && !isFromIme && focused.isEditable &&
            (direction == View.FOCUS_LEFT || direction == View.FOCUS_RIGHT)
        ) {
            val (current, isHint) = readNodeTextState(focused)
            val newPos = AccessibilityTextEditor.computeCursorMove(
                current = current,
                isHint = isHint,
                selStart = focused.textSelectionStart,
                selEnd = focused.textSelectionEnd,
                cursorAtStart = cursorAtStartByUser,
                moveLeft = (direction == View.FOCUS_LEFT),
            )
            if (newPos != null) {
                setNodeSelection(focused, newPos, newPos)
                cursorAtStartByUser = (newPos == 0)
                return
            }
        }

        val next = focused?.focusSearch(direction)
        if (next != null) {
            cursorAtStartByUser = false
            next.performAction(AccessibilityNodeInfo.ACTION_FOCUS)
            next.performAction(AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS)
        } else if (!isFromIme) {
            // Fallback directional swipe on Android TV launchers
            when (direction) {
                View.FOCUS_UP -> performSwipe(0.5, 0.65, 0.5, 0.35, 160)
                View.FOCUS_DOWN -> performSwipe(0.5, 0.35, 0.5, 0.65, 160)
                View.FOCUS_LEFT -> performSwipe(0.65, 0.5, 0.35, 0.5, 160)
                View.FOCUS_RIGHT -> performSwipe(0.35, 0.5, 0.65, 0.5, 160)
            }
        }
    }

    private fun clickFocusedNode() {
        val focused = findFocusedNodeWithImeFlag()?.first
        if (focused != null) {
            focused.performAction(AccessibilityNodeInfo.ACTION_CLICK)
        } else if (rootInActiveWindow != null || getInteractiveWindowsSafe().isNotEmpty()) {
            performTap(0.5, 0.5, 85L)
        }
    }

    private fun readNodeTextState(node: AccessibilityNodeInfo): Pair<String, Boolean> {
        val isHint = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && node.isShowingHintText
        val text = node.text?.toString() ?: ""
        return text to isHint
    }

    private fun setNodeSelection(node: AccessibilityNodeInfo, start: Int, end: Int) {
        val args = Bundle().apply {
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, start)
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, end)
        }
        node.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, args)
    }

    private fun applyTextAndCursor(target: AccessibilityNodeInfo, newText: String, newCursor: Int) {
        val args = Bundle().apply {
            putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, newText)
        }
        target.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)
        val clamped = newCursor.coerceIn(0, newText.length)
        setNodeSelection(target, clamped, clamped)
    }

    fun insertText(text: String) {
        if (text.isEmpty()) return
        val target = findEditableTarget() ?: return
        val (current, isHint) = readNodeTextState(target)
        val (newText, newCursor) = AccessibilityTextEditor.computeInsert(
            current = current,
            isHint = isHint,
            selStart = target.textSelectionStart,
            selEnd = target.textSelectionEnd,
            cursorAtStart = cursorAtStartByUser,
            inserted = text,
        )
        cursorAtStartByUser = false
        applyTextAndCursor(target, newText, newCursor)
    }

    private fun deleteText(forward: Boolean, clearAll: Boolean) {
        val target = findEditableTarget() ?: return
        val (current, isHint) = readNodeTextState(target)
        val result = AccessibilityTextEditor.computeDelete(
            current = current,
            isHint = isHint,
            selStart = target.textSelectionStart,
            selEnd = target.textSelectionEnd,
            cursorAtStart = cursorAtStartByUser,
            forward = forward,
            clearAll = clearAll,
        ) ?: return
        val (newText, newCursor) = result
        applyTextAndCursor(target, newText, newCursor)
        cursorAtStartByUser = (newText.isNotEmpty() && newCursor == 0)
    }

    fun handleKeyEvent(code: String, ctrl: Boolean, alt: Boolean, shift: Boolean) {
        when (code) {
            "Backspace" -> deleteText(forward = false, clearAll = ctrl)
            "Delete" -> deleteText(forward = true, clearAll = ctrl)
            "Escape" -> performGlobalAction(GLOBAL_ACTION_BACK)
            "Home" -> {
                val target = findEditableTarget() ?: return
                val (current, isHint) = readNodeTextState(target)
                if (!isHint && current.isNotEmpty()) {
                    setNodeSelection(target, 0, 0)
                    cursorAtStartByUser = true
                }
            }
            "End" -> {
                val target = findEditableTarget() ?: return
                val (current, isHint) = readNodeTextState(target)
                if (!isHint && current.isNotEmpty()) {
                    setNodeSelection(target, current.length, current.length)
                    cursorAtStartByUser = false
                }
            }
            "ArrowLeft" -> moveFocusOrClick(View.FOCUS_LEFT)
            "ArrowRight" -> moveFocusOrClick(View.FOCUS_RIGHT)
            "ArrowUp" -> moveFocusOrClick(View.FOCUS_UP)
            "ArrowDown" -> moveFocusOrClick(View.FOCUS_DOWN)
            "Enter", "NumpadEnter" -> clickFocusedNode()
            "KeyA" -> if (ctrl && !alt) {
                val target = findEditableTarget() ?: return
                val (current, isHint) = readNodeTextState(target)
                if (!isHint && current.isNotEmpty()) {
                    setNodeSelection(target, 0, current.length)
                    cursorAtStartByUser = false
                }
            }
        }
    }

    private fun findEditableTarget(): AccessibilityNodeInfo? {
        val allWindows = getInteractiveWindowsSafe()
        val nonImeActive = allWindows.filter {
            it.type != AccessibilityWindowInfo.TYPE_INPUT_METHOD && (it.isFocused || it.isActive)
        }
        val nonImeOther = allWindows.filter {
            it.type != AccessibilityWindowInfo.TYPE_INPUT_METHOD && !(it.isFocused || it.isActive)
        }
        val imeWindows = allWindows.filter { it.type == AccessibilityWindowInfo.TYPE_INPUT_METHOD }

        // 1. Prefer input-focused editable node in active/application windows
        for (win in nonImeActive + nonImeOther) {
            val focused = win.root?.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
            findEditableNode(focused)?.let { return it }
        }
        val activeRoot = rootInActiveWindow
        findEditableNode(activeRoot?.findFocus(AccessibilityNodeInfo.FOCUS_INPUT))?.let { return it }
        for (win in imeWindows) {
            val focused = win.root?.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
            findEditableNode(focused)?.let { return it }
        }

        // 2. Fallback: best editable node in active/application window trees (handles IME holding focus)
        for (win in nonImeActive) {
            findBestEditableInTree(win.root)?.let { return it }
        }
        findBestEditableInTree(activeRoot)?.let { return it }
        for (win in nonImeOther) {
            findBestEditableInTree(win.root)?.let { return it }
        }
        for (win in imeWindows) {
            findBestEditableInTree(win.root)?.let { return it }
        }
        return null
    }

    private fun findBestEditableInTree(root: AccessibilityNodeInfo?): AccessibilityNodeInfo? {
        if (root == null) return null
        var visibleCandidate: AccessibilityNodeInfo? = null
        var anyCandidate: AccessibilityNodeInfo? = null

        fun walk(node: AccessibilityNodeInfo): AccessibilityNodeInfo? {
            if (node.isEditable) {
                if (node.isFocused) return node
                if (visibleCandidate == null && node.isVisibleToUser) {
                    visibleCandidate = node
                }
                if (anyCandidate == null) {
                    anyCandidate = node
                }
            }
            for (i in 0 until node.childCount) {
                val child = node.getChild(i) ?: continue
                walk(child)?.let { return it }
            }
            return null
        }

        return walk(root) ?: visibleCandidate ?: anyCandidate
    }

    private fun findEditableNode(node: AccessibilityNodeInfo?): AccessibilityNodeInfo? {
        if (node == null) return null
        if (node.isEditable) return node
        for (i in 0 until node.childCount) {
            val found = findEditableNode(node.getChild(i))
            if (found != null) return found
        }
        return null
    }

    companion object {
        @Volatile
        var instance: RemoteAssistService? = null

        fun isEnabled(): Boolean = instance != null
    }
}
