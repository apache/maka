// A C++ exception barrier for the Rust code that calls into C++ libraries
// (`msftedit.dll`'s text services): `cxx_guard.rs` says why it is needed.
//
// Built with `/EHs /EHc- /Gy` (`build.rs`): synchronous C++ exceptions only (a
// structured exception, an access violation, still goes on to the process's
// handlers), no assumption that a function with C linkage cannot throw so the
// `catch` below stays even though `body` is a Rust function, and function-level
// linking so non-test binaries dead-strip `nsh_cxx_guard_test_throw`.

typedef void (*nsh_cxx_body)(void* context);

// Runs `body(context)`; 0 when it returned, 1 when a C++ exception left it
// (the exception is caught here and destroyed).
extern "C" int nsh_cxx_guard(nsh_cxx_body body, void* context) {
    try {
        body(context);
        return 0;
    } catch (...) {
        return 1;
    }
}

// Throws a C++ exception, as `msftedit.dll` does on an arithmetic overflow
// (`SafeIntException`): for the tests of the barrier.
extern "C" void nsh_cxx_guard_test_throw() {
    throw 7;
}
