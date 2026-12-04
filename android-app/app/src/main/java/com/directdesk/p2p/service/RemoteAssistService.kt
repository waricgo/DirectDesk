package com.directdesk.p2p.service

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.graphics.Path
import android.os.Bundle
import android.view.View
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo

class RemoteAssistService : AccessibilityService() {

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
        if (instance === this) instance = null
    }

    fun performTap(xNorm: Double, yNorm: Double, durationMs: Long = 60L) {
        val dm = resources.displayMetrics
        val x = (xNorm.coerceIn(0.0, 1.0) * dm.widthPixels).toFloat()
        val y = (yNorm.coerceIn(0.0, 1.0) * dm.heightPixels).toFloat()
        val path = Path().apply { moveTo(x, y) }
        val stroke = GestureDescription.StrokeDescription(path, 0L, durationMs.coerceIn(30L, 1200L))
        val gesture = GestureDescription.Builder().addStroke(stroke).build()
        dispatchGesture(gesture, null, null)
    }

    fun performSwipe(
        x1Norm: Double,
        y1Norm: Double,
        x2Norm: Double,
        y2Norm: Double,
        durationMs: Long = 260L,
    ) {
        val dm = resources.displayMetrics
        val x1 = (x1Norm.coerceIn(0.0, 1.0) * dm.widthPixels).toFloat()
        val y1 = (y1Norm.coerceIn(0.0, 1.0) * dm.heightPixels).toFloat()
        val x2 = (x2Norm.coerceIn(0.0, 1.0) * dm.widthPixels).toFloat()
        val y2 = (y2Norm.coerceIn(0.0, 1.0) * dm.heightPixels).toFloat()
        val path = Path().apply {
            moveTo(x1, y1)
            lineTo(x2, y2)
        }
        val stroke = GestureDescription.StrokeDescription(path, 0L, durationMs.coerceIn(100L, 1500L))
        val gesture = GestureDescription.Builder().addStroke(stroke).build()
        dispatchGesture(gesture, null, null)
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

    private fun moveFocusOrClick(direction: Int) {
        val root = rootInActiveWindow ?: return
        val focused = root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
            ?: root.findFocus(AccessibilityNodeInfo.FOCUS_ACCESSIBILITY)
        val next = focused?.focusSearch(direction)
        if (next != null) {
            next.performAction(AccessibilityNodeInfo.ACTION_FOCUS)
            next.performAction(AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS)
        } else {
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
        val root = rootInActiveWindow ?: return
        val focused = root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
            ?: root.findFocus(AccessibilityNodeInfo.FOCUS_ACCESSIBILITY)
        if (focused != null) {
            focused.performAction(AccessibilityNodeInfo.ACTION_CLICK)
        } else {
            performTap(0.5, 0.5, 60)
        }
    }

    fun insertText(text: String) {
        val root = rootInActiveWindow ?: return
        val target = findEditableNode(root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT))
            ?: findEditableNode(root)
            ?: return
        val current = target.text?.toString() ?: ""
        val combined = if (text.length == 1) current + text else text
        val args = Bundle().apply {
            putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, combined)
        }
        target.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)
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
