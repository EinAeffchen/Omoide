//! Static sqlite-vec registration (replaces Python's `load_extension` code in
//! `app/database.py`, including the frozen-build `vec0` path discovery).

use std::sync::Once;

static REGISTER: Once = Once::new();

/// Registers sqlite-vec as an SQLite auto extension: every connection opened
/// afterwards (by any pool) gets the `vec0` module and `vec_*` functions.
/// Idempotent; [`crate::connect`] calls it.
pub fn register_sqlite_vec() {
    REGISTER.call_once(|| {
        // SAFETY: `sqlite3_vec_init` is the extension entry point compiled from
        // sqlite-vec.c with SQLITE_CORE (it links against the same bundled
        // libsqlite3 that sqlx uses). SQLite calls auto extensions with the
        // `(db, pzErrMsg, pApi)` signature; the crate declares it without
        // arguments, hence the cast through a raw pointer, exactly as the
        // sqlite-vec crate's own test does.
        #[allow(unsafe_code)]
        let rc = unsafe {
            libsqlite3_sys::sqlite3_auto_extension(Some(std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(
                    *mut libsqlite3_sys::sqlite3,
                    *mut *mut std::ffi::c_char,
                    *const libsqlite3_sys::sqlite3_api_routines,
                ) -> std::ffi::c_int,
            >(
                ::sqlite_vec::sqlite3_vec_init as *const (),
            )))
        };
        assert_eq!(
            rc,
            libsqlite3_sys::SQLITE_OK,
            "sqlite3_auto_extension(sqlite-vec) failed"
        );
    });
}
