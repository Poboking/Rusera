//! Decode a Kotlin-written save container and re-encode it for Kotlin to read.
//!
//! Usage: `save_codec_roundtrip <input.sav> <output.sav>`

use std::env;
use std::fs;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: save_codec_roundtrip <input.sav> <output.sav>");
        return ExitCode::from(2);
    }
    let bytes = match fs::read(&args[1]) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("read {}: {error}", args[1]);
            return ExitCode::from(1);
        }
    };
    let save = match rusera_vm_save::decode(&bytes) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("decode: {error}");
            return ExitCode::from(1);
        }
    };
    let encoded = rusera_vm_save::encode(&save);
    if let Err(error) = fs::write(&args[2], &encoded) {
        eprintln!("write {}: {error}", args[2]);
        return ExitCode::from(1);
    }
    println!("roundtrip_in={} roundtrip_out={}", bytes.len(), encoded.len());
    ExitCode::SUCCESS
}
