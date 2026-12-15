// Win32 operations target only the application process launched by the desktop smoke test.
using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

namespace ShellmateDesktop {
    public static class Native {
        [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
        [StructLayout(LayoutKind.Sequential)] struct BitmapInfo {
            public uint Size; public int Width, Height; public ushort Planes, Bits;
            public uint Compression, ImageSize; public int XPels, YPels; public uint Used, Important;
        }
        public sealed class CaptureInfo {
            public int Width { get; set; }
            public int Height { get; set; }
            public int SampledColors { get; set; }
            public uint Dpi { get; set; }
        }
        delegate bool EnumCallback(IntPtr window, IntPtr state);
        [DllImport("user32.dll")] static extern bool EnumWindows(EnumCallback callback, IntPtr state);
        [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr window, StringBuilder name, int size);
        [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
        [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr window);
        [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr window);
        [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rect);
        [StructLayout(LayoutKind.Sequential)] struct Point { public int X, Y; }
        [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr window, out Rect rect);
        [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr window, ref Point point);
        [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr window);
        [DllImport("user32.dll")] public static extern int GetSystemMetrics(int metric);
        [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
        [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr window);
        [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
        [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int width, int height, uint flags);
        [DllImport("user32.dll")] static extern bool MoveWindow(IntPtr window, int x, int y, int width, int height, bool repaint);
        [DllImport("user32.dll", SetLastError = true)] static extern bool PostMessageW(IntPtr window, uint message, UIntPtr wparam, IntPtr lparam);
        [DllImport("user32.dll", SetLastError = true)] static extern IntPtr SendMessageTimeoutW(IntPtr window, uint message, UIntPtr wparam, IntPtr lparam, uint flags, uint timeout, out UIntPtr result);
        [DllImport("user32.dll")] static extern uint MapVirtualKeyW(uint key, uint kind);
        [DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr window);
        [DllImport("user32.dll")] static extern int ReleaseDC(IntPtr window, IntPtr dc);
        [DllImport("gdi32.dll")] static extern IntPtr CreateCompatibleDC(IntPtr dc);
        [DllImport("gdi32.dll")] static extern bool DeleteDC(IntPtr dc);
        [DllImport("gdi32.dll")] static extern bool GdiFlush();
        [DllImport("gdi32.dll")] static extern IntPtr CreateDIBSection(IntPtr dc, ref BitmapInfo info, uint usage, out IntPtr bits, IntPtr section, uint offset);
        [DllImport("gdi32.dll")] static extern IntPtr SelectObject(IntPtr dc, IntPtr obj);
        [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr obj);
        [DllImport("gdi32.dll")] static extern bool BitBlt(IntPtr dest, int x, int y, int width, int height, IntPtr source, int sourceX, int sourceY, uint operation);

        public static IntPtr Find(uint process) {
            IntPtr found = IntPtr.Zero;
            EnumWindows((window, _) => {
                uint owner; GetWindowThreadProcessId(window, out owner);
                var name = new StringBuilder(128);
                GetClassNameW(window, name, name.Capacity);
                if (owner == process && name.ToString() == "Zed::Window" && IsWindowVisible(window)) {
                    found = window; return false;
                }
                return true;
            }, IntPtr.Zero);
            return found;
        }
        public static void Responsive(IntPtr window) {
            UIntPtr result;
            if (SendMessageTimeoutW(window, 0, UIntPtr.Zero, IntPtr.Zero, 2, 3000, out result) == IntPtr.Zero)
                throw new Exception("Application window is unresponsive");
        }
        public static void Post(IntPtr window, uint message, uint value) {
            if (!PostMessageW(window, message, (UIntPtr)value, IntPtr.Zero))
                throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
        }
        public static void Key(IntPtr window, uint key) {
            uint scan = MapVirtualKeyW(key, 0);
            if (!PostMessageW(window, 0x100, (UIntPtr)key, (IntPtr)(1L | ((long)scan << 16))) ||
                !PostMessageW(window, 0x101, (UIntPtr)key, (IntPtr)(1L | ((long)scan << 16) | 0xc0000000L)))
                throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
        }
        public static void Text(IntPtr window, string text) {
            foreach (char c in text) {
                UIntPtr result;
                if (SendMessageTimeoutW(window, 0x102, (UIntPtr)c, (IntPtr)1, 2, 3000, out result) == IntPtr.Zero)
                    throw new Exception("Text input timed out");
            }
        }
        static IntPtr Position(Point point) {
            return new IntPtr((point.X & 0xffff) | (point.Y << 16));
        }
        // GPUI resolves WM_NCHITTEST against the most recent mouse event. Keep the probe
        // local to the fixture window and never move the desktop cursor or synthesize clicks.
        static void CheckHit(IntPtr window, int width, double scale, int fromRight, int expected, string area) {
            var point = new Point { X = width - (int)Math.Round(fromRight * scale), Y = (int)Math.Round(26 * scale) };
            UIntPtr result;
            if (SendMessageTimeoutW(window, 0x0200, UIntPtr.Zero, Position(point), 2, 3000, out result) == IntPtr.Zero ||
                !ClientToScreen(window, ref point) ||
                SendMessageTimeoutW(window, 0x0084, UIntPtr.Zero, Position(point), 2, 3000, out result) == IntPtr.Zero)
                throw new Exception("Caption probe failed for " + area);
            if (result.ToUInt64() != (ulong)expected)
                throw new Exception($"{area}: expected hit {expected}, got {result} at {fromRight} DIP from right");
        }
        // A working non-client hitbox can still have an empty icon. Inspect
        // the center of each control in Capture's top-down 32-bit BMP, clear
        // of button edges. Both light and dark themes need visible contrast.
        static void CheckCaptionInk(IntPtr window, string screenshot, int clientWidth, double scale) {
            var image = File.ReadAllBytes(screenshot);
            int width = BitConverter.ToInt32(image, 18), height = -BitConverter.ToInt32(image, 22);
            Rect frame;
            var origin = new Point();
            if (!GetWindowRect(window, out frame) || !ClientToScreen(window, ref origin))
                throw new Exception("Cannot locate caption in screenshot");
            int right = origin.X + clientWidth - Math.Max(0, frame.Left);
            int cy = origin.Y + (int)Math.Round(26 * scale) - Math.Max(0, frame.Top);
            int radius = (int)Math.Ceiling(8 * scale);
            for (int control = 0; control < 3; control++) {
                int cx = right - (int)Math.Round((23 + 46 * control) * scale);
                if (cx - radius < 0 || cx + radius >= width || cy - radius < 0 || cy + radius >= height)
                    throw new Exception("Caption icon outside screenshot");
                int min = 255, max = 0;
                for (int y = cy - radius; y <= cy + radius; y++) {
                    for (int x = cx - radius; x <= cx + radius; x++) {
                        int index = 54 + 4 * (y * width + x);
                        int value = (image[index] + 2 * image[index+1] + image[index+2]) / 4;
                        min = Math.Min(min, value);
                        max = Math.Max(max, value);
                    }
                }
                if (max - min < 40) {
                    string name = control == 0 ? "Close" : control == 1 ? "Maximize/Restore" : "Minimize";
                    throw new Exception($"{name} icon missing or too faint in {Path.GetFileName(screenshot)}");
                }
            }
        }
        public static void CheckCaption(IntPtr window, string screenshot) {
            IntPtr old = SetThreadDpiAwarenessContext((IntPtr)(-4));
            try {
                Rect rect;
                double scale = GetDpiForWindow(window) / 96.0;
                if (scale <= 0 || !GetClientRect(window, out rect)) throw new Exception("Could not measure client area");
                CheckCaptionInk(window, screenshot, rect.Right, scale);
                // 3 × 46 DIP, 26 DIP draggable separator, 3 DIP padding and the 32 DIP theme button.
                CheckHit(window, rect.Right, scale, 23, 20, "Close");       // HTCLOSE
                CheckHit(window, rect.Right, scale, 69, 9, "Maximize");     // HTMAXBUTTON
                CheckHit(window, rect.Right, scale, 115, 8, "Minimize");    // HTMINBUTTON
                CheckHit(window, rect.Right, scale, 151, 2, "Separator");  // HTCAPTION
                CheckHit(window, rect.Right, scale, 183, 1, "Appearance"); // HTCLIENT
            } finally { if (old != IntPtr.Zero) SetThreadDpiAwarenessContext(old); }
        }
        // The isolated profile has a single local tab, so the toolbar shows
        // the full Commands and AI labels. Target only the owned client area.
        public static void ClickAi(IntPtr window, uint process) {
            IntPtr old = SetThreadDpiAwarenessContext((IntPtr)(-4));
            try {
                Rect client;
                uint owner;
                GetWindowThreadProcessId(window, out owner);
                double scale = GetDpiForWindow(window) / 96.0;
                if (owner != process || GetForegroundWindow() != window || scale <= 0 ||
                    !GetClientRect(window, out client) || client.Right < 940 * scale)
                    throw new Exception("AI click requires a visible, full-width test window");
                // From the right: caption 164, padding 3, theme 32, two gaps 4,
                // Commands ~90, then the middle of the AI button (~26).
                var point = new Point { X = client.Right - (int)Math.Round(319 * scale), Y = (int)Math.Round(26 * scale) };
                var position = Position(point);
                if (!PostMessageW(window, 0x0200, UIntPtr.Zero, position) ||
                    !PostMessageW(window, 0x0201, (UIntPtr)1, position) ||
                    !PostMessageW(window, 0x0202, UIntPtr.Zero, position))
                    throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
            } finally { if (old != IntPtr.Zero) SetThreadDpiAwarenessContext(old); }
        }

        // Capture() emits 32-bit top-down BMPs with a 54-byte header. The
        // unconfigured drawer has a blue setup button, absent from the blank
        // right edge of the terminal. Exclude the caption and bottom controls.
        public static int SetupPixels(string path, uint dpi) {
            var image = File.ReadAllBytes(path);
            int width = BitConverter.ToInt32(image, 18), height = -BitConverter.ToInt32(image, 22);
            double scale = dpi / 96.0;
            int count = 0;
            for (int y = (int)(155 * scale); y < height - 125 * scale; y++) {
                for (int x = Math.Max(0, width - (int)(340 * scale)); x < width - 30 * scale; x++) {
                    int i = 54 + 4 * (y * width + x);
                    if (image[i] > 160 && image[i] - image[i+2] > 85 && image[i] - image[i+1] > 50) count++;
                }
            }
            return count;
        }
        public static void Fit(IntPtr window) {
            IntPtr old = SetThreadDpiAwarenessContext((IntPtr)(-4));
            try {
                int width = Math.Min(1280, GetSystemMetrics(0) - 40);
                int height = Math.Min(800, GetSystemMetrics(1) - 80);
                if (width < 640 || height < 480) throw new Exception("Desktop is too small for UI validation");
                if (!MoveWindow(window, 20, 20, width, height, true)) throw new Exception("Could not position test window");
                SetForegroundWindow(window);
            } finally { if (old != IntPtr.Zero) SetThreadDpiAwarenessContext(old); }
        }
        public static void Foreground(IntPtr window) {
            // Only promote our fixture window. No keyboard or mouse input goes to another application.
            SetWindowPos(window, new IntPtr(-1), 0, 0, 0, 0, 0x43);
            SetForegroundWindow(window);
        }
        public static CaptureInfo Capture(IntPtr window, uint process, string destination) {
            uint foreground;
            GetWindowThreadProcessId(GetForegroundWindow(), out foreground);
            if (foreground != process || !IsWindowVisible(window) || IsIconic(window))
                throw new Exception("Fixture window must be visible and in the foreground before capture");
            IntPtr oldDpi = SetThreadDpiAwarenessContext((IntPtr)(-4));
            IntPtr screen = IntPtr.Zero, memory = IntPtr.Zero, bitmap = IntPtr.Zero, previous = IntPtr.Zero;
            try {
                Rect bounds;
                if (!GetWindowRect(window, out bounds)) throw new Exception("Could not read window bounds");
                int x = Math.Max(0, bounds.Left), y = Math.Max(0, bounds.Top);
                int width = Math.Min(GetSystemMetrics(0), bounds.Right) - x;
                int height = Math.Min(GetSystemMetrics(1), bounds.Bottom) - y;
                if (width < 640 || height < 400) throw new Exception("Window is outside the captured desktop");
                var info = new BitmapInfo { Size = 40, Width = width, Height = -height, Planes = 1, Bits = 32 };
                screen = GetDC(IntPtr.Zero); memory = CreateCompatibleDC(screen);
                IntPtr pixels;
                bitmap = CreateDIBSection(screen, ref info, 0, out pixels, IntPtr.Zero, 0);
                if (screen == IntPtr.Zero || memory == IntPtr.Zero || bitmap == IntPtr.Zero || pixels == IntPtr.Zero)
                    throw new Exception("Could not allocate screenshot buffer");
                previous = SelectObject(memory, bitmap);
                if (!BitBlt(memory, 0, 0, width, height, screen, x, y, 0x40cc0020))
                    throw new Exception("Desktop capture failed");
                // Synchronize GDI before accessing the DIB memory directly.
                if (!GdiFlush()) throw new Exception("Desktop capture did not finish drawing");
                byte[] bytes = new byte[checked(width * height * 4)];
                Marshal.Copy(pixels, bytes, 0, bytes.Length);
                var colors = new HashSet<int>();
                for (int row = 20; row < height - 20; row += 7)
                    for (int col = 20; col < width - 20; col += 7) {
                        int at = (row * width + col) * 4;
                        colors.Add(bytes[at] | (bytes[at + 1] << 8) | (bytes[at + 2] << 16));
                    }
                using (var output = new BinaryWriter(File.Create(destination))) {
                    output.Write((ushort)0x4d42); output.Write((uint)(54 + bytes.Length));
                    output.Write((uint)0); output.Write((uint)54); output.Write((uint)40);
                    output.Write(width); output.Write(-height); output.Write((ushort)1); output.Write((ushort)32);
                    output.Write((uint)0); output.Write((uint)bytes.Length);
                    output.Write((int)0); output.Write((int)0); output.Write((uint)0); output.Write((uint)0);
                    output.Write(bytes);
                }
                if (colors.Count < 16) throw new Exception("Screenshot is blank or has no rendered UI: " + destination);
                return new CaptureInfo { Width = width, Height = height, Dpi = GetDpiForWindow(window), SampledColors = colors.Count };
            } finally {
                if (previous != IntPtr.Zero && memory != IntPtr.Zero) SelectObject(memory, previous);
                if (bitmap != IntPtr.Zero) DeleteObject(bitmap);
                if (memory != IntPtr.Zero) DeleteDC(memory);
                if (screen != IntPtr.Zero) ReleaseDC(IntPtr.Zero, screen);
                if (oldDpi != IntPtr.Zero) SetThreadDpiAwarenessContext(oldDpi);
            }
        }
    }
}
