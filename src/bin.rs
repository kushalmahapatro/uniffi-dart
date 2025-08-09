use std::env;
use std::path::PathBuf;

fn print_usage() {
    eprintln!(
        "Usage: uniffi_bindgen_dart --udl <path/to/api.udl> --out-dir <output_dir> [--library <path/to/lib>]...\n\n  --udl       Path to the .udl file\n  --out-dir   Output directory for generated .dart files\n  --library   Optional path(s) to prebuilt library(ies). Pass multiple --library flags for multi-crate metadata."
    );
}

fn main() {
    let mut args = env::args().skip(1);
    let mut udl: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut library_files: Vec<PathBuf> = Vec::new();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--udl" => {
                if let Some(v) = args.next() {
                    udl = Some(PathBuf::from(v));
                } else {
                    print_usage();
                    std::process::exit(1);
                }
            }
            "--out-dir" => {
                if let Some(v) = args.next() {
                    out_dir = Some(PathBuf::from(v));
                } else {
                    print_usage();
                    std::process::exit(1);
                }
            }
            "--library" => {
                if let Some(v) = args.next() {
                    library_files.push(PathBuf::from(v));
                } else {
                    print_usage();
                    std::process::exit(1);
                }
            }
            _ => {
                eprintln!("Unknown argument: {}", arg);
                print_usage();
                std::process::exit(1);
            }
        }
    }

    let udl = udl.unwrap_or_else(|| {
        print_usage();
        std::process::exit(1);
    });
    let out_dir = out_dir.unwrap_or_else(|| {
        print_usage();
        std::process::exit(1);
    });

    let udl = camino::Utf8PathBuf::from_path_buf(udl).expect("udl path must be valid UTF-8");
    let out_dir = camino::Utf8PathBuf::from_path_buf(out_dir).expect("out dir must be valid UTF-8");
    if library_files.is_empty() {
        let generator = uniffi_dart::gen::DartBindingGenerator {};
        // Generate from UDL only
        uniffi_bindgen::generate_external_bindings(
            &generator,
            &udl,
            None::<&camino::Utf8Path>,
            Some(out_dir.as_path()),
            None::<&camino::Utf8Path>,
            None::<&str>,
            true,
        )
        .expect("failed to generate Dart bindings");
    } else {
        // Generate in library mode for each provided library
        let udl_ref = udl.as_path();
        let out_dir_ref = out_dir.as_path();
        for lib in library_files {
            let lib =
                camino::Utf8PathBuf::from_path_buf(lib).expect("library path must be valid UTF-8");
            uniffi_dart::gen::generate_dart_bindings(udl_ref, None, Some(out_dir_ref), &lib, true)
                .expect("failed to generate Dart bindings in library mode");
        }
    }
}
