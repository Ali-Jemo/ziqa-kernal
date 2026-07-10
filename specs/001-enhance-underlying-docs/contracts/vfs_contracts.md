# VFS Scheme Trait Contracts

This contract specifies the Redox-style VFS Scheme interface that drivers, file systems, and virtual resources must implement.

## 1. Unified Resource Path Format

All VFS operations address resources via path strings containing the namespace scheme prefix:

`scheme_name://path/to/resource`

For example:
- `debug://` (Serial output console)
- `pipe://1` (Anonymous pipe handle)
- `irq://33` (Interrupt trigger handler)

## 2. Scheme Trait Definition

Defined in `src/scheme/mod.rs`:

```rust
pub trait Scheme: Send + Sync {
    /// Open a resource at the given path
    fn open(&self, path: &str, flags: usize) -> SchemeResult<usize>;
    
    /// Read from a resource
    fn read(&self, id: usize, buf: &mut [u8]) -> SchemeResult<usize>;
    
    /// Write to a resource
    fn write(&self, id: usize, buf: &[u8]) -> SchemeResult<usize>;
    
    /// Check for readiness events. Used by the event scheme.
    fn fevent(&self, _id: usize, _flags: usize) -> SchemeResult<usize> {
        Ok(0) // Default: not ready
    }
    
    /// Close a resource
    fn close(&self, id: usize) -> SchemeResult<()>;
}
```

## 3. Method Specifications

### `open`
- **Arguments**: `path: &str` (sub-path relative to scheme root), `flags: usize` (open options, e.g. O_RDONLY, O_WRONLY).
- **Returns**: `Ok(usize)` representing a unique numeric resource ID scoped to this scheme instance, or `Err(AbiError)`.

### `read`
- **Arguments**: `id: usize` (opened resource ID), `buf: &mut [u8]` (destination buffer).
- **Returns**: `Ok(usize)` representing the number of bytes read, or `Err(AbiError)`.

### `write`
- **Arguments**: `id: usize` (opened resource ID), `buf: &[u8]` (source buffer).
- **Returns**: `Ok(usize)` representing the number of bytes written, or `Err(AbiError)`.

### `close`
- **Arguments**: `id: usize`.
- **Returns**: `Ok(())` on success, or `Err(AbiError)`.
