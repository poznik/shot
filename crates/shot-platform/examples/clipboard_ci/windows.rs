use std::process::{Child, Command};
use std::thread::sleep;
use std::time::{Duration, Instant};

use shot_core::image::BgrxView;
use shot_platform::win::Clipboard;
use windows::Win32::System::DataExchange::{
    GetClipboardSequenceNumber, IsClipboardFormatAvailable,
};
use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
use windows::Win32::System::ProcessStatus::{
    GetPerformanceInfo, GetProcessMemoryInfo, PERFORMANCE_INFORMATION, PROCESS_MEMORY_COUNTERS_EX2,
};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};

#[path = "reader.rs"]
mod reader;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SIZES: [(u32, u32); 2] = [(2560, 1440), (3840, 2160)];
const SERIES: usize = 40;
const IDLE: Duration = Duration::from_secs(5);
const SELECTION: Duration = Duration::from_millis(100);

pub fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let Some(mode) = args.first() else {
        // A fresh process in each case isolates its allocator, windows and clipboard handles.
        let mut ok = true;
        for (index, (w, h)) in SIZES.iter().enumerate() {
            println!("\n=== production {w}x{h} ===");
            let result = child("case", index)?.status()?;
            if !result.success() {
                eprintln!("FAILED {w}x{h}: {result}");
                ok = false;
            } else {
                // The producer and its owner window are gone. Pasting must still work.
                wait(child("read", index)?.arg("0").spawn()?)?;
                wait(child("replace", index)?.spawn()?)?;
            }
        }
        wait(child("timeout", 0)?.env("SHOT_CI_STALL", "1").spawn()?)?;
        wait(child("stale", 0)?.spawn()?)?;
        wait(child("cancel", 0)?.spawn()?)?;
        return if ok {
            Ok(())
        } else {
            Err("clipboard checks failed".into())
        };
    };
    let index = args.get(1).ok_or("missing size")?.parse::<usize>()?;
    let &(w, h) = SIZES.get(index).ok_or("invalid size")?;
    match mode.as_str() {
        "read" => reader::check(w, h, args.get(2).ok_or("missing frame")?.parse()?),
        "replace" => Ok(Clipboard::new()?.set_text("Shot CI clipboard replacement")?),
        "case" => measure(index),
        "timeout" => timeout((w, h)),
        "stale" => stale((w, h)),
        "cancel" => cancel(),
        _ => Err("invalid mode".into()),
    }
}

fn cancel() -> Result<()> {
    let owner = Clipboard::new()?;
    owner.set_text("Preserve on cancel")?;
    let before = owner.revision();
    for delay in [Duration::ZERO, SELECTION] {
        owner.prepare_image();
        sleep(delay);
        owner.discard_prepared();
    }
    idle(Instant::now());
    if owner.revision() != before {
        return Err("preparation or cancellation changed the clipboard".into());
    }
    // A small region takes the direct path and discards a prepared child.
    owner.prepare_image();
    sleep(SELECTION);
    let mut data = [0; 16];
    owner.set_image(synthetic(&mut data, (2, 2), 8, 1), 96.0)?;
    let revision = owner.revision();
    idle(Instant::now());
    if revision == before || revision != owner.revision() {
        return Err("small region was lost or replaced".into());
    }
    println!("writer cancelled before/after launch and on small region; no late writes");
    Ok(())
}

fn stale(size: (u32, u32)) -> Result<()> {
    let owner = Clipboard::new()?;
    for (width, height) in [(2, 2), size] {
        owner.prepare_image();
        sleep(SELECTION);
        owner.set_text("old")?;
        let revision = owner.revision();
        owner.set_text("newer")?;
        let now = owner.revision();
        let stride = width as usize * 4;
        let mut data = vec![0; stride * height as usize];
        let image = synthetic(&mut data, (width, height), stride, 1);
        if owner.set_if_current(image, 96.0, revision).is_ok() || owner.revision() != now {
            return Err("a stale retry replaced a newer copy".into());
        }
        println!("stale retry {width}x{height}: clipboard preserved");
    }
    Ok(())
}

fn timeout(size: (u32, u32)) -> Result<()> {
    let owner = Clipboard::new()?;
    owner.set_text("Preserve on timeout")?;
    let previous = unsafe { GetClipboardSequenceNumber() };
    let stride = size.0 as usize * 4;
    let mut data = vec![0; stride * size.1 as usize];
    let image = synthetic(&mut data, size, stride, 1);
    let start = Instant::now();
    let failed = owner.set_image(image, 96.0).is_err();
    let elapsed = start.elapsed();
    if !failed || !(1.8..4.0).contains(&elapsed.as_secs_f64()) {
        return Err(format!("writer timeout failed: {elapsed:?}").into());
    }
    // Pump past the simulated loader delay to catch a late publish too.
    idle(Instant::now());
    if previous != unsafe { GetClipboardSequenceNumber() } {
        return Err("writer timeout changed the clipboard".into());
    }
    println!("writer timeout after {elapsed:?}, clipboard preserved");
    Ok(())
}

fn child(mode: &str, index: usize) -> Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(mode).arg(index.to_string());
    Ok(command)
}

// EmptyClipboard may send WM_DESTROYCLIPBOARD synchronously to our owner window.
fn pump() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&msg);
        }
    }
}

fn wait(mut child: Child) -> Result<()> {
    let start = Instant::now();
    loop {
        pump();
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(format!("subprocess: {status}").into())
            };
        }
        if start.elapsed() > Duration::from_secs(30) {
            child.kill()?;
            child.wait()?;
            return Err("clipboard child timed out".into());
        }
        sleep(Duration::from_millis(1));
    }
}

fn idle(since: Instant) {
    while let Some(left) = IDLE.checked_sub(since.elapsed()) {
        pump();
        sleep(left.min(Duration::from_millis(10)));
    }
    pump();
}

fn memory(stage: &str) -> Result<f64> {
    let mut p = PROCESS_MEMORY_COUNTERS_EX2 {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
        ..Default::default()
    };
    let mut system = PERFORMANCE_INFORMATION::default();
    unsafe {
        GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut p).cast(), p.cb)?;
        GetPerformanceInfo(&mut system, size_of_val(&system) as u32)?;
    }
    if p.PrivateWorkingSetSize == 0 {
        return Err("private working set unavailable".into());
    }
    let mib = |n: usize| n as f64 / (1024.0 * 1024.0);
    let private = mib(p.PrivateWorkingSetSize);
    // Machine-wide commit includes all other processes and is only context for the sample.
    println!(
        "{stage}: private_ws={private:.3} private_commit={:.3} ws={:.3} system_commit={:.3} MiB",
        mib(p.PrivateUsage),
        mib(p.WorkingSetSize),
        mib(system.CommitTotal * system.PageSize)
    );
    Ok(private)
}

fn pixel(x: u32, y: u32, frame: u8) -> [u8; 3] {
    [
        (x + y * 31 + u32::from(frame)) as u8,
        (y + x / 11) as u8,
        (x ^ (y * 17)) as u8,
    ]
}

fn synthetic(
    data: &mut [u8],
    (width, height): (u32, u32),
    stride: usize,
    frame: u8,
) -> BgrxView<'_> {
    for (y, row) in data.chunks_exact_mut(stride).enumerate() {
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[..3].copy_from_slice(&pixel(x as u32, y as u32, frame));
            px[3] = 0;
        }
    }
    BgrxView {
        data,
        width,
        height,
        stride,
    }
}

fn measure(index: usize) -> Result<()> {
    let (width, height) = SIZES[index];
    let owner = Clipboard::new()?;
    // Cover replacing data owned by this thread, which receives WM_DESTROYCLIPBOARD.
    owner.set_text("Shot CI previous owner")?;
    let baseline = memory("before")?;
    let mut max_idle = 0.0f64;
    for (count, label, warm) in [
        (1, "single", false),
        (SERIES, "cold", false),
        (SERIES, "prepared", true),
    ] {
        let mut samples = Vec::with_capacity(SERIES);
        let mut setup = Vec::with_capacity(SERIES);
        let base = if warm { SERIES } else { 0 };
        let mut last = Instant::now();
        // Include padding on the single frame to check a crop from a larger source.
        let stride = width as usize * 4 + if count == 1 { 32 } else { 0 };
        let mut data = vec![0; stride * height as usize];
        for frame in base + 1..=base + count {
            let view = synthetic(&mut data, (width, height), stride, frame as u8);
            if warm {
                let t = Instant::now();
                owner.prepare_image();
                setup.push(t.elapsed().as_secs_f64() * 1000.0);
                sleep(SELECTION);
            }
            let start = Instant::now();
            owner.set_image(view, 96.0)?;
            last = Instant::now();
            let ms = (last - start).as_secs_f64() * 1000.0;
            if count == 1 {
                println!("first_ms={ms:.3}");
            } else {
                samples.push(ms);
            }
            pump();
        }
        drop(data);
        memory(&format!("{label}_released_source"))?;
        wait(
            child("read", index)?
                .arg((base + count).to_string())
                .spawn()?,
        )?;
        idle(last);
        max_idle = max_idle.max(memory(&format!("{label}_5s"))?);
        if count == SERIES {
            let (p50, p95) = percentiles(samples);
            println!(
                "production {label} {width}x{height} n={SERIES} p50={p50:.3} p95={p95:.3} ms max_idle_ws={max_idle:.3} delta={:.3} MiB",
                max_idle - baseline
            );
            if p95 > 60.0 {
                println!(
                    "::warning::Clipboard {label} p95 on this VM is {p95:.3} ms. Check the end-to-end budget on the reference PC."
                );
            }
            if warm {
                let (p50, p95) = percentiles(setup);
                println!(
                    "prepare_image n={SERIES} p50={p50:.3} p95={p95:.3} ms selection={SELECTION:?}"
                );
            }
        }
    }
    wait(child("replace", index)?.spawn()?)?;
    idle(Instant::now());
    let replaced = memory("external_replacement_5s")?;
    if unsafe {
        IsClipboardFormatAvailable(CF_UNICODETEXT.0.into()).is_err()
            || IsClipboardFormatAvailable(CF_DIB.0.into()).is_ok()
    } {
        return Err("external clipboard replacement did not persist".into());
    }
    if max_idle.max(replaced) > 20.0 || max_idle.max(replaced) - baseline > 5.0 {
        return Err("private working set exceeds the five-second budget".into());
    }
    let stride = width as usize * 4;
    let mut data = vec![0; stride * height as usize];
    owner.set_image(synthetic(&mut data, (width, height), stride, 0), 96.0)?;
    Ok(())
}

fn percentiles(mut samples: Vec<f64>) -> (f64, f64) {
    samples.sort_by(f64::total_cmp);
    (
        (samples[SERIES / 2 - 1] + samples[SERIES / 2]) * 0.5,
        samples[(SERIES * 95).div_ceil(100) - 1],
    )
}
