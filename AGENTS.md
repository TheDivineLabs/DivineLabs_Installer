# DivineLabs Installer

On the owner's workstation keep source/caches under W:\DEV; canonical repository:
W:\DEV\projects\divinelabs\DivineLabs_Installer. Scratch: W:\DEV\.cache\temp;
retained artifacts: W:\DEV\artifacts. Other platforms/hosted CI use their workspace.

Keep Rust package and transaction code independent of the desktop feature. OS integration belongs in platform modules.
Keep the Classic wizard scoped to its own window and the desktop entry point thin.
The Avalonia projects retain the 0.2.x embedding contract. Build and verify the Rust SDK through scripts/publish.ps1 and scripts/smoke-native.ps1.
New programs use the public config contract. Preserve the Idle Slayer layout and document intentional differences.
Use proportional checks; do not launch games or install into actual user application folders during tests.
Transaction edits need focused failure/recovery tests; UI edits need affected renders.
Do not claim an OS is verified until that OS's native CI build and smoke check pass.
