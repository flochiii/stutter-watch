# Anti-Cheat Safety & Hook-Free Design

Stutter Watch is designed to observe system and frame timing **without injecting code into games**.

## What Stutter Watch Does NOT Do
- No DLL injection or API hooking (`Present`, `SwapBuffers`, `vkQueuePresentKHR`, DirectX, etc.).
- No reading or writing game process memory.
- No custom kernel driver.
- No overlays attached inside the game's graphics context.
- No telemetry or remote data uploads.

## How It Collects Telemetry
- **Windows:** Standard OS APIs (ETW frame events when permitted, PDH performance counters, DXGI/NVML read-only queries, toolhelp process metadata). The Desktop FPS HUD is a separate click-through layered OS window.
- **Linux:** Standard `/proc`, `/sys`, PSI pressure counters, optional NVML, and X11/Wayland desktop metadata.
- **Android:** Public system APIs, Shizuku, or optional root-assisted frame statistics (user-controlled).

## Important Notes
- Exclusive fullscreen games may occlude the layered HUD window. Switch to borderless fullscreen to keep the HUD visible.
- Anti-cheat policies are owned by each game vendor. While Stutter Watch uses only read-only OS interfaces comparable to standard system monitors, always check the policy of a specific competitive title if you have concerns.
- The source code is licensed under `GPL-3.0-only` and can be audited directly.
