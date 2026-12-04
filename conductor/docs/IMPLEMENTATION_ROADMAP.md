# Memory Compression System: Implementation Roadmap

## Executive Summary
A kernel-level memory compression pipeline exists (LZ4 engine, sharded store, page-fault decompression path), but as of the 2026-11 audit it does **not** yet increase effective RAM: the background daemon is a disabled no-op, the store costs one frame per compressed page, and the swap/eviction tier is dead code. See "Measured-in-source limitations" below.

## Current State: Phase 1-5 Completed — with caveats (verified 2026-11)

### Key Components Implemented:
*   **Compression Engine:** Adaptive system using LZ4 (for warm data) and an RLE stub (for cold data). Entropy detection prevents CPU thrashing on incompressible data.
*   **CompressedPageStore:** Sharded, thread-safe memory pool (32 shards) to manage compressed page storage without global lock contention.
*   **Fault Handler:** Fully integrated into the OS page fault path; handles transparent on-demand decompression, frame allocation, and TLB invalidation.
*   **Background Daemon:** ⚠️ **Disabled no-op** — `compression/daemon.rs` exists but does nothing; the shell calls it every 5 s as a no-op. Nothing proactively compresses pages.
*   **Capability Integration:** Security-aware design; processes can opt-in/out via `ResourceKind::MemoryCompression` capability tokens.
*   **Kernel-mode Compositor:** Manages SHM-backed surfaces, tracks dirty regions, composites to GPU framebuffer (with BGA fallback), and forwards input events.
*   **Built-in Demo Client:** Rust-based kernel thread providing an animated surface demo.

### ⚠️ Measured-in-source limitations (2026-11 audit)

*   **No memory savings:** `CompressedPageStore` allocates **one dedicated 4 KiB frame per compressed page** — a compressed page still occupies a full frame. The source frame is also deliberately retained (bump-only allocator note in `abi/syscall.rs`), so compression currently *costs* memory.
*   **Dead swap:** `memory::swap::init` is never called, `handle_swap_fault` is never invoked from the page-fault path, and `evict_one` (CLOCK algorithm) has no callers. The tiered-swap half of the design is unimplemented.
*   **Reclamation:** ordinary unmap paths now contain frame/store release logic; do not carry forward the older blanket claim that every unmap leaks. Huge-page release still needs separate scrutiny; see `src/memory/paging.rs`.

---

---

## Future Roadmap (Next Steps for Developers)

### 1. Advanced Compression Backend
*   **Task:** Replace the RLE stub in `engine.rs` with a high-performance Deflate or Zstd implementation (C-FFI or high-quality Rust `no_std` crate).
*   **Goal:** Increase the compression ratio for the "Cold" memory tier to maximize effective RAM.

### 2. ML-Driven Page Classification
*   **Task:** Replace the `LruBasic` policy in `classifier.rs` with a lightweight ML inference model.
*   **Goal:** Predict page access patterns more accurately than simple LRU, reducing false-positive compression (compressing pages that are about to be used).

### 3. eBPF Telemetry & Tuning
*   **Task:** Implement eBPF hooks to export compression statistics (ratio, latency, throughput) in real-time.
*   **Goal:** Allow userspace tools to tune compression thresholds dynamically based on system workload.

### 4. Memory Pressure Integration
*   **Task:** Integrate the daemon's compression threshold with the global kernel memory pressure signals.
*   **Goal:** Increase compression aggressiveness automatically when physical RAM usage exceeds high-water marks.
