# macOS guest image (local only)

Built by the manager (`floatspace_core::macos::build_image`) as `localhost/floatspace-macos:latest`; never pushed
to a registry. Pins our forks floatspace-org/reims-vgpu and floatspace-org/qemu-reims-vgpu (branch
`floatspace/main`, see the `ARG`s): upstream steelbrain/reims-vgpu + its QEMU, plus our D-Bus display fixes and the
headless dma-buf frame export with a configurable refresh rate (`refresh-hz`).
Origin: the macOS POC (`ai-projects/winfloat/macos-poc`, 2026-12-15).
