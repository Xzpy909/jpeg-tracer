//! Measures how long decoding JPEG files and encoding their pixels again takes,
//! without reading and writing files. Prints milliseconds per megapixel, the
//! best of five runs, on one thread.
//!
//! `cargo run --release --example speed -- photo.jpg other.jpg`

use jpeg_tracer::{Decoder, Encoder};
use std::error::Error;
use std::hint::black_box;
use std::time::Instant;

fn best_of_five<T, E>(mut run: impl FnMut() -> Result<T, E>) -> Result<f64, E> {
    let mut best = f64::INFINITY;
    for _ in 0..5 {
        let start = Instant::now();
        black_box(run()?);
        best = best.min(start.elapsed().as_secs_f64() * 1000.0);
    }
    Ok(best)
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("decode  decode16  progressive  baseline");
    for path in std::env::args_os().skip(1) {
        let file = std::fs::read(&path)?;
        let decoder = Decoder::new(&file);
        let image = decoder.decode()?;
        let encoder = Encoder::new(image.width, image.height, image.format)
            .inverted_cmyk(image.inverted_cmyk);
        let baseline = encoder.clone().progressive(false);

        let megapixels = f64::from(image.width) * f64::from(image.height) / 1e6;
        println!(
            "{:6.1}  {:8.1}  {:11.1}  {:8.1}  {}",
            best_of_five(|| decoder.decode())? / megapixels,
            best_of_five(|| decoder.decode16())? / megapixels,
            best_of_five(|| encoder.encode(&image.data))? / megapixels,
            best_of_five(|| baseline.encode(&image.data))? / megapixels,
            path.to_string_lossy(),
        );
    }
    Ok(())
}
