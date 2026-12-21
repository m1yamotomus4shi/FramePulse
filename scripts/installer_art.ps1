# Draws the installer's side and corner images in the app's HUD style, using its own display font.
Add-Type -AssemblyName System.Drawing
$root = Split-Path $PSScriptRoot -Parent
$fonts = New-Object System.Drawing.Text.PrivateFontCollection
$fonts.AddFontFile("$root\assets\fonts\Orbitron.ttf")
$bg = [System.Drawing.Color]::FromArgb(3, 10, 20)
$line = [System.Drawing.Color]::FromArgb(40, 104, 148)
$azure = [System.Drawing.Color]::FromArgb(118, 204, 255)
$ice = [System.Drawing.Color]::FromArgb(196, 238, 255)

function New-Art($w, $h, $draw, $name) {
    $bmp = New-Object System.Drawing.Bitmap $w, $h
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = 'AntiAlias'
    $g.TextRenderingHint = 'AntiAliasGridFit'
    $g.Clear($bg)
    & $draw $g $w $h
    $bmp.Save("$root\assets\installer\$name", [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()
}

function Draw-Frame($g, $x, $y, $w, $h, $c, $pen) {
    $pts = @(@(($x + $c), $y), @(($x + $w), $y), @(($x + $w), ($y + $h - $c)), @(($x + $w - $c), ($y + $h)), @($x, ($y + $h)), @($x, ($y + $c))) |
        ForEach-Object { New-Object System.Drawing.PointF $_[0], $_[1] }
    $g.DrawPolygon($pen, [System.Drawing.PointF[]]$pts)
}

function Draw-Pulse($g, $x, $y, $size, $width) {
    $shape = @(@(0.0, 0.55), @(0.25, 0.55), @(0.39, 0.15), @(0.57, 0.85), @(0.72, 0.38), @(0.81, 0.55), @(1.0, 0.55))
    $pts = [System.Drawing.PointF[]]($shape | ForEach-Object { New-Object System.Drawing.PointF ($x + $_[0] * $size), ($y + $_[1] * $size) })
    foreach ($glow in @(@(($width * 3), 40), @($width, 255))) {
        $pen = New-Object System.Drawing.Pen ([System.Drawing.Color]::FromArgb($glow[1], $ice)), $glow[0]
        $pen.LineJoin = 'Round'; $pen.StartCap = 'Round'; $pen.EndCap = 'Round'
        $g.DrawLines($pen, $pts)
    }
}

New-Art 328 628 {
    param($g, $w, $h)
    $grid = New-Object System.Drawing.Pen ([System.Drawing.Color]::FromArgb(45, $line)), 1
    for ($i = 0; $i -lt $w; $i += 41) { $g.DrawLine($grid, $i, 0, $i, $h) }
    for ($i = 0; $i -lt $h; $i += 41) { $g.DrawLine($grid, 0, $i, $w, $i) }
    Draw-Frame $g 14 14 ($w - 28) ($h - 28) 36 (New-Object System.Drawing.Pen $line, 3)
    Draw-Frame $g 24 24 ($w - 48) ($h - 48) 30 (New-Object System.Drawing.Pen ([System.Drawing.Color]::FromArgb(22, 62, 94)), 2)
    Draw-Pulse $g 54 150 220 9
    $center = New-Object System.Drawing.StringFormat
    $center.Alignment = 'Center'
    $title = New-Object System.Drawing.Font $fonts.Families[0], 30, ([System.Drawing.FontStyle]::Bold), ([System.Drawing.GraphicsUnit]::Pixel)
    $small = New-Object System.Drawing.Font $fonts.Families[0], 13, ([System.Drawing.FontStyle]::Regular), ([System.Drawing.GraphicsUnit]::Pixel)
    $g.DrawString("FRAMEPULSE", $title, (New-Object System.Drawing.SolidBrush $azure), [float]($w / 2), [float]420, $center)
    $g.DrawString("// SYSTEM TELEMETRY", $small, (New-Object System.Drawing.SolidBrush $line), [float]($w / 2), [float]466, $center)
} "side.png"

New-Art 110 110 {
    param($g, $w, $h)
    Draw-Frame $g 3 3 ($w - 7) ($h - 7) 22 (New-Object System.Drawing.Pen $azure, 4)
    Draw-Pulse $g 17 17 76 6
} "corner.png"
