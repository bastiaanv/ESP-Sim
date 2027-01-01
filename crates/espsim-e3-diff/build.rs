// SPDX-License-Identifier: GPL-3.0-or-later
// TEST EQUIPMENT ONLY: simulator test code, never for therapy.

fn main() {
    cc::Build::new()
        .file("c/eversense.c")
        .file("shim/shim.c")
        .file("shim/shim_state.c")
        .include("c")
        .include("shim")
        // The vendored C's own warnings are not ours to fix.
        .warnings(false)
        .compile("eversense_diff");
    for f in [
        "c/eversense.c",
        "c/eversense.h",
        "shim/shim.c",
        "shim/shim_state.c",
        "shim/shim.h",
        "shim/shim_int.h",
        "shim/dash.h",
    ] {
        println!("cargo:rerun-if-changed={f}");
    }
}
