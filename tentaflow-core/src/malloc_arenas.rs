// =============================================================================
// File: malloc_arenas.rs - cap the number of glibc malloc arenas
// =============================================================================
//
// glibc hands a thread that meets lock contention its own malloc arena, up to
// eight per core. A freed block stays in the arena that served it, so a process
// with many busy threads (tokio workers and blocking pool, fjall, r2d2) keeps
// growing in resident memory while its live heap stays flat. The 60-minute
// bridge soak on rig26 grew 11 MiB with the default (21 arenas holding 45 MiB
// of free blocks) and 4 MiB with two arenas, at the same live heap. Two arenas
// also made the bridge pumps' parallel writes wait on the allocator (Kafka in
// route: 0.47 of the raw client with two, 0.60 to 0.65 with four), so the cap is four.
// The 60-minute soak with four arenas grew 6 MiB (limit 8), two arenas grew 5.

/// Arenas when the operator does not choose a number.
pub const DEFAULT_MAX_ARENAS: i32 = 4;

/// Caps glibc malloc arenas at [`DEFAULT_MAX_ARENAS`]. When `MALLOC_ARENA_MAX`
/// is set, glibc reads it itself and this leaves it alone. Call it first thing
/// in `main`, before any thread starts: the cap stops new arenas, it does not
/// merge the ones already made. Does nothing outside Linux with glibc.
pub fn cap_malloc_arenas() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        if std::env::var_os("MALLOC_ARENA_MAX").is_some() {
            return;
        }
        // SAFETY: `mallopt` only sets a glibc tunable from two plain integers.
        unsafe {
            libc::mallopt(libc::M_ARENA_MAX, DEFAULT_MAX_ARENAS);
        }
    }
}
