# Libs / uapi Scan Result

## libs/
- `libs/` does **not** exist in this repo.
- No user-facing library crates were found under `libs/`.

## src/uapi/
- `src/uapi/` does **not exist** either.

## Closest existing kernel-side syscall/ABI surface
If you’re designing a Ziqa-native syscall ABI layer, the existing area to integrate with is not in `libs/`, but under `src/abi/`:
- `src/abi/mod.rs`
- `src/abi/syscall.rs`
- `src/abi/handler.rs`
- `src/abi/redox.rs`
- `src/abi/usercopy.rs`
- `src/abi/linux/*`

There are no separate `libs/*` user-facing syscall wrapper libraries present today.
