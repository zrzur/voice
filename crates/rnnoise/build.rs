//! Builds RNNoise from csrc/ as RNNoise's own configure would by default:
//! weights read from a buffer (USE_WEIGHTS_FILE: the model is
//! model/*.bin, built into the program), no debug float weights
//! (DISABLE_DEBUG_FLOAT: the int8 layers compute, as in the app), no
//! run-time CPU dispatch (the plain C path, as the app's WebAssembly build).

fn main() {
    let files = [
        "denoise.c",
        "rnn.c",
        "pitch.c",
        "kiss_fft.c",
        "celt_lpc.c",
        "nnet.c",
        "nnet_default.c",
        "parse_lpcnet_weights.c",
        "rnnoise_tables.c",
        "rnnoise_data.c",
    ];
    let mut build = cc::Build::new();
    build
        .include("csrc")
        .define("USE_WEIGHTS_FILE", None)
        .define("DISABLE_DEBUG_FLOAT", None)
        .define("RNNOISE_BUILD", None)
        .opt_level(3)
        .warnings(false);
    if build.get_compiler().is_like_msvc() {
        // M_PI and friends
        build.define("_USE_MATH_DEFINES", None);
    }
    for f in files {
        build.file(format!("csrc/{f}"));
    }
    build.compile("rnnoise");
    println!("cargo:rerun-if-changed=csrc");
    println!("cargo:rerun-if-changed=model");
}
