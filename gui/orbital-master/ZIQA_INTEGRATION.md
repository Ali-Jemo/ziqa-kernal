# Orbital integration

Orbital is a Redox-derived userspace compositor, separate from YOU Shell and the
in-kernel compositor. Its source is in this directory; the kernel feature
`orbital` enables the integration, and `embed-orbital` embeds the compressed
Orbital ELF. The GUI runner builds Orbital for `x86_64-unknown-redox` with
`ziqa-bga-direct`, compresses it, builds a matching kernel image, and starts
QEMU:

```sh
make run-gui
```

This is not a non-destructive shared-host runner: the Makefile and script use
`pkill -9 qemu-system-x86_64`, and the script refreshes `disk.img`. Avoid it
when other QEMU instances or the disk image are in use. See
[`tools/run-gui.sh`](../../tools/run-gui.sh) for its prerequisites and exact
behavior.

The compositor's dirty-rectangle machinery belongs to Orbital, not YOU Shell.
Direct BGA and bridge paths differ; see [GUI live paths](../LIVE_PATH.md) and
[compositor IPC](../../conductor/docs/COMPOSITOR_IPC.md). A successful build
alone does not establish that input, a guest client, or display presentation
works on a particular machine.
