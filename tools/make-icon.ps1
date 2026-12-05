$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$root = Split-Path -Parent $PSScriptRoot
$assets = Join-Path $root 'assets'
New-Item -ItemType Directory -Force -Path $assets | Out-Null

Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @"
using System;
using System.Drawing;
using System.Drawing.Drawing2D;

public static class IconDraw
{
    public static GraphicsPath Rounded(float x, float y, float w, float h, float r)
    {
        float d = r * 2f;
        var p = new GraphicsPath();
        p.AddArc(x, y, d, d, 180, 90);
        p.AddArc(x + w - d, y, d, d, 270, 90);
        p.AddArc(x + w - d, y + h - d, d, d, 0, 90);
        p.AddArc(x, y + h - d, d, d, 90, 90);
        p.CloseFigure();
        return p;
    }

    public static Bitmap Draw(int size)
    {
        float k = size / 1024f;
        var bmp = new Bitmap(size, size, System.Drawing.Imaging.PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(bmp))
        {
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.InterpolationMode = InterpolationMode.HighQualityBicubic;
            g.PixelOffsetMode = PixelOffsetMode.HighQuality;
            g.Clear(Color.Transparent);

            using (var bg = Rounded(24 * k, 24 * k, 976 * k, 976 * k, 210 * k))
            using (var brush = new LinearGradientBrush(
                new PointF(0, 0), new PointF(size, size),
                Color.FromArgb(255, 39, 54, 73), Color.FromArgb(255, 13, 19, 27)))
            {
                g.FillPath(brush, bg);
                using (var pen = new Pen(Color.FromArgb(255, 74, 98, 124), 8 * k))
                    g.DrawPath(pen, bg);
            }

            using (var drive = Rounded(180 * k, 258 * k, 664 * k, 372 * k, 72 * k))
            using (var brush = new LinearGradientBrush(
                new PointF(180 * k, 258 * k), new PointF(844 * k, 630 * k),
                Color.FromArgb(255, 158, 218, 255), Color.FromArgb(255, 55, 132, 199)))
            {
                g.FillPath(brush, drive);
                using (var pen = new Pen(Color.FromArgb(255, 12, 24, 36), 10 * k))
                    g.DrawPath(pen, drive);
            }

            using (var slot = Rounded(240 * k, 322 * k, 310 * k, 26 * k, 13 * k))
            using (var brush = new SolidBrush(Color.FromArgb(255, 21, 33, 46)))
                g.FillPath(brush, slot);

            using (var pen = new Pen(Color.FromArgb(255, 34, 91, 140), 8 * k))
                g.DrawLine(pen, 200 * k, 468 * k, 824 * k, 468 * k);
            using (var led = new SolidBrush(Color.FromArgb(255, 52, 211, 153)))
                g.FillEllipse(led, 744 * k, 540 * k, 56 * k, 56 * k);
            using (var pen = new Pen(Color.FromArgb(255, 12, 24, 36), 8 * k))
                g.DrawEllipse(pen, 744 * k, 540 * k, 56 * k, 56 * k);

            var folder = new GraphicsPath();
            folder.AddArc(420 * k, 520 * k, 40 * k, 40 * k, 180, 90);
            folder.AddLine(440 * k, 520 * k, 620 * k, 520 * k);
            folder.AddLine(620 * k, 520 * k, 700 * k, 570 * k);
            folder.AddLine(700 * k, 570 * k, 860 * k, 570 * k);
            folder.AddArc(840 * k, 570 * k, 40 * k, 40 * k, 270, 90);
            folder.AddLine(880 * k, 590 * k, 880 * k, 808 * k);
            folder.AddArc(840 * k, 788 * k, 40 * k, 40 * k, 0, 90);
            folder.AddLine(860 * k, 828 * k, 440 * k, 828 * k);
            folder.AddArc(420 * k, 788 * k, 40 * k, 40 * k, 90, 90);
            folder.CloseFigure();
            using (folder)
            using (var brush = new LinearGradientBrush(
                new PointF(0, 520 * k), new PointF(0, 828 * k),
                Color.FromArgb(255, 247, 251, 255), Color.FromArgb(255, 194, 217, 238)))
            {
                g.FillPath(brush, folder);
                using (var pen = new Pen(Color.FromArgb(255, 14, 26, 38), 10 * k))
                    g.DrawPath(pen, folder);
            }

            using (var pen = new Pen(Color.FromArgb(150, 116, 145, 172), 7 * k))
                g.DrawLine(pen, 470 * k, 606 * k, 760 * k, 606 * k);

            using (var badge = new SolidBrush(Color.FromArgb(255, 52, 211, 153)))
                g.FillEllipse(badge, 706 * k, 660 * k, 208 * k, 208 * k);
            using (var pen = new Pen(Color.FromArgb(255, 12, 24, 36), 10 * k))
                g.DrawEllipse(pen, 706 * k, 660 * k, 208 * k, 208 * k);

            using (var pen = new Pen(Color.White, 30 * k))
            {
                pen.StartCap = LineCap.Round;
                pen.EndCap = LineCap.Round;
                pen.LineJoin = LineJoin.Round;
                g.DrawLines(pen, new PointF[]
                {
                    new PointF(762 * k, 766 * k),
                    new PointF(800 * k, 804 * k),
                    new PointF(862 * k, 730 * k)
                });
            }
        }
        return bmp;
    }
}
"@

$source = [IconDraw]::Draw(1024)
$source.Save((Join-Path $assets 'icon-1024.png'), [System.Drawing.Imaging.ImageFormat]::Png)

function Resize-Icon([System.Drawing.Bitmap]$source, [int]$size) {
    $bmp = New-Object System.Drawing.Bitmap($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    try {
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
        $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
        $g.Clear([System.Drawing.Color]::Transparent)
        $g.DrawImage($source, 0, 0, $size, $size)
    } finally {
        $g.Dispose()
    }
    return $bmp
}

$sizes = 16, 20, 24, 32, 40, 48, 64, 128, 256
$pngs = @{}
foreach ($s in $sizes) {
    $b = Resize-Icon $source $s
    try {
        $ms = New-Object System.IO.MemoryStream
        $b.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
        $pngs[$s] = $ms.ToArray()
        $ms.Dispose()
        if ($s -eq 256) {
            $b.Save((Join-Path $assets 'icon-256.png'), [System.Drawing.Imaging.ImageFormat]::Png)
        }
    } finally {
        $b.Dispose()
    }
}

$ms = New-Object System.IO.MemoryStream
$bw = New-Object System.IO.BinaryWriter($ms)
$bw.Write([uint16]0)
$bw.Write([uint16]1)
$bw.Write([uint16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
foreach ($s in $sizes) {
    $data = $pngs[$s]
    $dim = if ($s -ge 256) { 0 } else { $s }
    $bw.Write([byte]$dim)
    $bw.Write([byte]$dim)
    $bw.Write([byte]0)
    $bw.Write([byte]0)
    $bw.Write([uint16]1)
    $bw.Write([uint16]32)
    $bw.Write([uint32]$data.Length)
    $bw.Write([uint32]$offset)
    $offset += $data.Length
}
foreach ($s in $sizes) { $bw.Write($pngs[$s]) }
$bw.Flush()
[System.IO.File]::WriteAllBytes((Join-Path $assets 'ext4reader.ico'), $ms.ToArray())
$bw.Dispose()
$ms.Dispose()

$b256 = Resize-Icon $source 256
try {
    $rect = New-Object System.Drawing.Rectangle(0, 0, 256, 256)
    $locked = $b256.LockBits($rect, [System.Drawing.Imaging.ImageLockMode]::ReadOnly, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    try {
        $rgba = New-Object byte[] (256 * 256 * 4)
        for ($y = 0; $y -lt 256; $y++) {
            $row = New-Object byte[] (256 * 4)
            [System.Runtime.InteropServices.Marshal]::Copy(
                [IntPtr]($locked.Scan0.ToInt64() + $y * $locked.Stride), $row, 0, $row.Length)
            for ($x = 0; $x -lt 256; $x++) {
                $i = $x * 4
                $o = $y * 1024 + $i
                $rgba[$o] = $row[$i + 2]
                $rgba[$o + 1] = $row[$i + 1]
                $rgba[$o + 2] = $row[$i]
                $rgba[$o + 3] = $row[$i + 3]
            }
        }
        [System.IO.File]::WriteAllBytes((Join-Path $assets 'icon_256.rgba'), $rgba)
    } finally {
        $b256.UnlockBits($locked)
    }
} finally {
    $b256.Dispose()
}

$source.Dispose()
Write-Host "icon: $((Get-Item (Join-Path $assets 'ext4reader.ico')).Length) bytes ico, $((Get-Item (Join-Path $assets 'icon_256.rgba')).Length) bytes rgba"
