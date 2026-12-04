# Build speed

For the current Cargo profiles, feature selection, and target-specific commands,
see [Build configuration](BUILD_OPTIMIZATION.md). Earlier claims about a
`dev-fast` profile, enabled sccache, and fixed speedup factors no longer describe
the checked-in configuration. Measure build timings on the machine and feature
set you intend to use.
