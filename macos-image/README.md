# macOS guest image (local only)

Built by the manager (`floatspace_core::macos::build_image`) as `localhost/floatspace-macos:latest`; never pushed
to a registry. Pins steelbrain/reims-vgpu and steelbrain/qemu-reims-vgpu (see `ARG`s) and applies our QEMU D-Bus
display patches (`patches/qemu`: anonymous p2p auth, UpdateDMABUF on register, 60 Hz listener refresh).
Origin: the macOS POC (`ai-projects/winfloat/macos-poc`, 2026-12-15).
