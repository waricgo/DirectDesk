param(
  [string]$RootDir = (Split-Path -Parent $PSScriptRoot)
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

function New-RoundedRectPath([float]$x, [float]$y, [float]$w, [float]$h, [float]$r) {
  $path = New-Object System.Drawing.Drawing2D.GraphicsPath
  $d = $r * 2
  $path.AddArc($x, $y, $d, $d, 180, 90)
  $path.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
  $path.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
  $path.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
  $path.CloseFigure()
  return $path
}

function Draw-FourCornerEmblem([System.Drawing.Graphics]$g, [float]$ox, [float]$oy, [float]$size, [bool]$roundClip, [bool]$roundedSquareBg) {
  $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
  $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
  $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic

  $state = $g.Save()
  if ($roundClip) {
    $clipPath = New-Object System.Drawing.Drawing2D.GraphicsPath
    $clipPath.AddEllipse($ox, $oy, $size, $size)
    $g.SetClip($clipPath)
  } elseif ($roundedSquareBg) {
    $clipPath = New-RoundedRectPath $ox $oy $size $size ($size * 0.22)
    $g.SetClip($clipPath)
  }

  # Deep navy diagonal background gradient
  $bgRect = [System.Drawing.RectangleF]::new($ox, $oy, $size, $size)
  $bgBrush = [System.Drawing.Drawing2D.LinearGradientBrush]::new(
    [System.Drawing.PointF]::new($ox, $oy),
    [System.Drawing.PointF]::new($ox + $size, $oy + $size),
    [System.Drawing.Color]::FromArgb(255, 11, 18, 34),
    [System.Drawing.Color]::FromArgb(255, 24, 39, 74)
  )
  $g.FillRectangle($bgBrush, $bgRect)

  # Subtle radial glow in the center
  $glowPath = New-Object System.Drawing.Drawing2D.GraphicsPath
  $glowPath.AddEllipse($ox + $size * 0.12, $oy + $size * 0.12, $size * 0.76, $size * 0.76)
  $glowBrush = New-Object System.Drawing.Drawing2D.PathGradientBrush($glowPath)
  $glowBrush.CenterColor = [System.Drawing.Color]::FromArgb(75, 16, 185, 129)
  $glowBrush.SurroundColors = @([System.Drawing.Color]::FromArgb(0, 16, 185, 129))
  $g.FillPath($glowBrush, $glowPath)

  # Subtle outer border ring
  $borderPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(65, 96, 165, 250), [Math]::Max(1.0, $size * 0.02))
  if ($roundClip) {
    $g.DrawEllipse($borderPen, $ox + $size * 0.015, $oy + $size * 0.015, $size * 0.97, $size * 0.97)
  } elseif ($roundedSquareBg) {
    $bPath = New-RoundedRectPath ($ox + $size * 0.015) ($oy + $size * 0.015) ($size * 0.97) ($size * 0.97) ($size * 0.21)
    $g.DrawPath($borderPen, $bPath)
  }

  $cx = $ox + $size * 0.5
  $cy = $oy + $size * 0.5

  # 4 inward arrows from the 4 corners pointing toward the center
  $shaftWidth = [Math]::Max(1.8, $size * 0.072)
  $arrowBrush = [System.Drawing.Drawing2D.LinearGradientBrush]::new(
    [System.Drawing.PointF]::new($ox, $oy),
    [System.Drawing.PointF]::new($ox + $size, $oy + $size),
    [System.Drawing.Color]::FromArgb(255, 56, 189, 248),
    [System.Drawing.Color]::FromArgb(255, 59, 130, 246)
  )
  $shaftPen = New-Object System.Drawing.Pen($arrowBrush, $shaftWidth)
  $shaftPen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
  $shaftPen.EndCap = [System.Drawing.Drawing2D.LineCap]::Flat

  $corners = @(
    @(-1, -1), # Top-Left -> Center
    @( 1, -1), # Top-Right -> Center
    @( 1,  1), # Bottom-Right -> Center
    @(-1,  1)  # Bottom-Left -> Center
  )

  $startDist = $size * 0.325
  $tipDist = $size * 0.115
  $headLen = $size * 0.115
  $headHalfW = $size * 0.095

  foreach ($c in $corners) {
    $sx = [float]$c[0]
    $sy = [float]$c[1]

    # Unit vector pointing inward (from corner toward center)
    $inv = [float](1.0 / [Math]::Sqrt(2.0))
    $dx = -$sx * $inv
    $dy = -$sy * $inv
    # Perpendicular unit vector
    $px = -$dy
    $py = $dx

    $xStart = $cx + $sx * $startDist
    $yStart = $cy + $sy * $startDist
    $xTip = $cx + $sx * $tipDist
    $yTip = $cy + $sy * $tipDist

    # Base of arrowhead slightly behind tip
    $xBase = $xTip - $dx * ($headLen * 0.72)
    $yBase = $yTip - $dy * ($headLen * 0.72)

    $g.DrawLine($shaftPen, $xStart, $yStart, $xBase, $yBase)

    # Crisp triangular arrowhead pointing to (xTip, yTip)
    $xWingBase = $xTip - $dx * $headLen
    $yWingBase = $yTip - $dy * $headLen
    $pts = [System.Drawing.PointF[]]@(
      [System.Drawing.PointF]::new($xTip, $yTip),
      [System.Drawing.PointF]::new(($xWingBase + $px * $headHalfW), ($yWingBase + $py * $headHalfW)),
      [System.Drawing.PointF]::new(($xWingBase - $px * $headHalfW), ($yWingBase - $py * $headHalfW))
    )
    $g.FillPolygon($arrowBrush, $pts)
  }

  # Central glowing emerald-cyan P2P core node
  $coreR = $size * 0.088
  $coreBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 16, 185, 129))
  $g.FillEllipse($coreBrush, $cx - $coreR, $cy - $coreR, $coreR * 2, $coreR * 2)

  $innerR = $size * 0.042
  $innerBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 209, 250, 229))
  $g.FillEllipse($innerBrush, $cx - $innerR, $cy - $innerR, $innerR * 2, $innerR * 2)

  $g.Restore($state)
}

function Save-IconPng([string]$path, [int]$size, [bool]$roundClip, [bool]$roundedSquareBg) {
  New-Item -ItemType Directory -Force -Path (Split-Path -Parent $path) | Out-Null
  $bmp = New-Object System.Drawing.Bitmap($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.Clear([System.Drawing.Color]::Transparent)
  Draw-FourCornerEmblem $g 0 0 $size $roundClip $roundedSquareBg
  $g.Dispose()
  $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
  $bmp.Dispose()
}

function Save-MultiSizeIco([string]$icoPath, [int[]]$sizes) {
  New-Item -ItemType Directory -Force -Path (Split-Path -Parent $icoPath) | Out-Null
  $pngBlobs = @()
  foreach ($s in $sizes) {
    $bmp = New-Object System.Drawing.Bitmap($s, $s, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.Clear([System.Drawing.Color]::Transparent)
    Draw-FourCornerEmblem $g 0 0 $s $false $true
    $g.Dispose()
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    $pngBlobs += ,($s, $ms.ToArray())
    $ms.Dispose()
  }

  $fs = New-Object System.IO.FileStream($icoPath, [System.IO.FileMode]::Create)
  $bw = New-Object System.IO.BinaryWriter($fs)
  # ICONDIR header: reserved=0, type=1 (ICO), count=N
  $bw.Write([uint16]0)
  $bw.Write([uint16]1)
  $bw.Write([uint16]$pngBlobs.Count)

  $offset = 6 + (16 * $pngBlobs.Count)
  foreach ($entry in $pngBlobs) {
    $sz = [int]$entry[0]
    $bytes = [byte[]]$entry[1]
    $dim = if ($sz -ge 256) { [byte]0 } else { [byte]$sz }
    $bw.Write($dim)              # width
    $bw.Write($dim)              # height
    $bw.Write([byte]0)           # color count
    $bw.Write([byte]0)           # reserved
    $bw.Write([uint16]1)         # planes
    $bw.Write([uint16]32)        # bit count
    $bw.Write([uint32]$bytes.Length)
    $bw.Write([uint32]$offset)
    $offset += $bytes.Length
  }
  foreach ($entry in $pngBlobs) {
    $bw.Write([byte[]]$entry[1])
  }
  $bw.Flush()
  $bw.Close()
  $fs.Close()
}

function Save-TvBannerPng([string]$path) {
  New-Item -ItemType Directory -Force -Path (Split-Path -Parent $path) | Out-Null
  $w = 320; $h = 180
  $bmp = New-Object System.Drawing.Bitmap($w, $h, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
  $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit

  $bgBrush = [System.Drawing.Drawing2D.LinearGradientBrush]::new(
    [System.Drawing.PointF]::new(0, 0),
    [System.Drawing.PointF]::new($w, $h),
    [System.Drawing.Color]::FromArgb(255, 11, 18, 34),
    [System.Drawing.Color]::FromArgb(255, 24, 39, 74)
  )
  $g.FillRectangle($bgBrush, 0, 0, $w, $h)

  # Left emblem
  Draw-FourCornerEmblem $g 26 34 112 $false $true

  # Title & subtitle on the right
  $titleFont = New-Object System.Drawing.Font("Segoe UI", 22, [System.Drawing.FontStyle]::Bold)
  $subFont = New-Object System.Drawing.Font("Segoe UI", 11, [System.Drawing.FontStyle]::Bold)
  $whiteBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 241, 245, 249))
  $cyanBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 52, 211, 153))

  $g.DrawString("DirectDesk", $titleFont, $whiteBrush, 150, 56)
  $g.DrawString("P2P REMOTE ACCESS", $subFont, $cyanBrush, 152, 98)

  $g.Dispose()
  $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
  $bmp.Dispose()
}

# 1. Android mipmap PNGs
$resRoot = Join-Path $RootDir "android-app\app\src\main\res"
$densities = @{
  "mipmap-mdpi"    = 48
  "mipmap-hdpi"    = 72
  "mipmap-xhdpi"   = 96
  "mipmap-xxhdpi"  = 144
  "mipmap-xxxhdpi" = 192
}
foreach ($kv in $densities.GetEnumerator()) {
  Save-IconPng (Join-Path $resRoot "$($kv.Key)\ic_launcher.png") $kv.Value $false $true
  Save-IconPng (Join-Path $resRoot "$($kv.Key)\ic_launcher_round.png") $kv.Value $true $false
}

# 2. Android TV banner PNG (320x180)
Save-TvBannerPng (Join-Path $resRoot "drawable-xhdpi\tv_banner.png")

# 3. Windows desktop icon PNG & multi-size ICO
$winBuild = Join-Path $RootDir "desktop-windows\build"
Save-IconPng (Join-Path $winBuild "icon.png") 256 $false $true
Save-MultiSizeIco (Join-Path $winBuild "icon.ico") @(16, 32, 48, 64, 128, 256)

Write-Output "Generated all Android mipmaps, TV banner PNG, and Windows icon.png / icon.ico!"
