#![cfg(not(target_arch = "wasm32"))]

use clap::Parser;
use rickify::{AudioData, Options, Progress, decode_target_spectra, run_blocking};
use std::{
    fs::File,
    io::{Write, stderr},
    path::{Path, PathBuf},
};

#[derive(Parser, Debug)]
#[command(about = "Rickify (cli version)", version)]
struct Cli {
    file: PathBuf,
    target: PathBuf,
    #[arg(short, long, default_value = "out.wav", help = "Output WAV path")]
    output: PathBuf,
    #[arg(short, long, default_value_t = 10, help = "The chunk length in ms")]
    chunk: u32,
    #[arg(
        short,
        long,
        default_value_t = 10_000_000,
        help = "The maximum amount of iterations"
    )]
    max_iterations: u64,
    #[arg(short, long, default_value_t = 100.0, help = "The target percentage")]
    percent: f32,
    #[arg(short, long, help = "Don't show progress")]
    quiet: bool,
}

fn load(path: &Path) -> anyhow::Result<AudioData> {
    let ext = path.extension().and_then(|e| e.to_str());
    AudioData::from_reader(File::open(path)?, ext)
}

fn save(out: &rickify::Output, path: &Path) -> anyhow::Result<()> {
    let spec = hound::WavSpec {
        channels: out.channels,
        sample_rate: out.rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };

    let mut w = hound::WavWriter::create(path, spec)?;

    for &s in &out.samples {
        w.write_sample(s)?;
    }

    w.finalize()?;
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    let d1 = load(&cli.file)?;
    let target_ext = cli.target.extension().and_then(|e| e.to_str());

    let target = decode_target_spectra(
        std::fs::read(&cli.target)?,
        target_ext,
        d1.rate(),
        cli.chunk,
    )?;

    let quiet = cli.quiet;
    let mut shown = false;

    let mut on_progress = |p: Progress| {
        if quiet {
            return;
        }

        shown = true;

        let mut err = stderr().lock();
        let _ = write!(
            err,
            "\r{:.2}% match  ({} iterations, {} swaps)",
            p.accuracy, p.iterations, p.swap_ct,
        );
        let _ = err.flush();
    };

    let out = run_blocking(
        d1,
        target,
        &Options {
            chunk: cli.chunk,
            max_iterations: cli.max_iterations,
            percent: cli.percent,
            use_gpu: cfg!(feature = "gpu"),
        },
        Some(&mut on_progress),
    )?;

    if shown {
        eprintln!();
    }

    save(&out, &cli.output)?;

    println!(
        "{:.1}% -> {:.1}% match after {} iterations, saved to {}",
        out.start,
        out.end,
        out.iterations,
        cli.output.display()
    );

    Ok(())
}
