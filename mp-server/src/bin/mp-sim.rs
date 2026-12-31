//! Run the AI traffic of a map for some hours without clients and report on it.
//!
//!   mp-sim [--map NAME] [--data-dir data] [--date 2026-12-16] [--from 4:30] [--hours 3] [--step 0.5]
//!
//! Checks what must never happen (trains overlapping, AI trains faster than allowed) and
//! lists what went wrong: trips that could not start, stops without a path, stuck trains.
//! Also which signals would be at stop for a player driving those trains (signalcheck.rs).
//!
//!   mp-sim --check-signals [--map NAME] [--threads N]
//!
//! drives every different run of all the map's day plans alone over the empty map, also over
//! the alternative platforms, and lists every signal that doesn't clear. For new map exports.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use clap::Parser;
use mp_server::gamedata::{GameData, NightService};
use mp_server::mapdata::MapData;
use mp_server::world::clock::WorldClock;
use mp_server::world::signalcheck::{self, Watcher};
use mp_server::world::traffic::{State, Traffic};
use mp_server::{dates, maps};

#[derive(Parser)]
struct Args {
    #[arg(long, default_value = "")]
    map: String,
    #[arg(long, default_value = "data")]
    data_dir: PathBuf,
    #[arg(long)]
    date: Option<String>,
    #[arg(long = "from", default_value = "4:30")]
    start: String,
    #[arg(long, default_value_t = 3.0)]
    hours: f64,
    /// simulation step in seconds
    #[arg(long, default_value_t = 0.5)]
    step: f64,
    #[arg(long, default_value_t = 3)]
    density: i64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// with the night trips before weekdays of all lines (config night_service)
    #[arg(long)]
    night: bool,
    /// drive every run of the day plans alone and list the signals that stay at stop
    #[arg(long)]
    check_signals: bool,
    /// runs driven at the same time by --check-signals (default: half the processors)
    #[arg(long)]
    threads: Option<usize>,
    /// print every problem
    #[arg(short)]
    v: bool,
}

fn check_signals(name: &str, map: Arc<MapData>, game: Arc<GameData>, args: &Args) -> bool {
    let threads = args.threads.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get() / 2));
    let t0 = Instant::now();
    let report = signalcheck::check_map(map.clone(), game, args.density, threads);
    let w = &report.watcher;
    println!(
        "{name}: {} different runs and {} over alternative platforms driven in {:.0} s; {} signals that can show stop passed, {} times",
        report.runs,
        report.runs_over_other_platforms,
        t0.elapsed().as_secs_f64(),
        w.signals.len(),
        w.passed
    );
    if !report.dropped_platforms.is_empty() {
        println!("alternative platforms without a way there in the trip's direction, not driven: {}", report.dropped_platforms.join(", "));
    }
    if !report.dead_ends.is_empty() {
        println!("runs the map's timetable leads nowhere, as in the game: {}", report.dead_ends.join("; "));
    }
    println!("{} signals not clear for a driver", w.findings.len());
    for line in w.report(&map) {
        println!("  {line}");
    }
    println!("{} runs not driven to their end", report.not_run.len());
    for line in report.not_run.iter().take(if args.v { usize::MAX } else { 25 }) {
        println!("  {line}");
    }
    w.findings.is_empty() && report.not_run.is_empty()
}

fn run(args: Args) -> Result<bool, String> {
    let name = maps::resolve(&args.map, &args.data_dir)?;
    let map_path = maps::find_export(&name, &args.data_dir).ok_or_else(|| format!("no map export for {name}"))?;
    let map = MapData::load(&map_path)?;
    let data_path = maps::find_data(&name, &args.data_dir).ok_or_else(|| format!("no game data for {name}"))?;
    let mut game = GameData::load(&data_path)?;
    let off_map = game.mark_off_map(&map);
    game.night_service = NightService::All(args.night);
    if args.check_signals {
        return Ok(check_signals(&name, Arc::new(map), Arc::new(game), &args));
    }
    let day = match &args.date {
        Some(d) => dates::parse_iso(d).ok_or("--date: expected YYYY-MM-DD")?,
        None => {
            use chrono::Datelike;
            let n = chrono::Local::now();
            dates::days_from_civil(n.year() as i64, n.month(), n.day())
        }
    };
    let (h, m) = args.start.split_once(':').ok_or("--from: expected H:MM")?;
    let minute = h.parse::<f64>().map_err(|e| e.to_string())? * 60.0 + m.parse::<f64>().map_err(|e| e.to_string())?;
    let clock = WorldClock::new(day, minute, 1.0);
    let mut traffic = Traffic::new(Arc::new(map), Arc::new(game), clock, args.density, args.seed, off_map);

    let end = traffic.clock.minutes + args.hours * 60.0;
    let t0 = Instant::now();
    let mut overlaps: HashMap<(u16, u16), u64> = HashMap::new();
    let (mut over_steps, mut over_max, mut over_where) = (0u64, 0.0f64, String::new());
    let mut max_trains = 0;
    let mut watcher = Watcher::default();
    let report_every = 30.0;
    let mut next_report = traffic.clock.minutes + report_every;
    for line in traffic.log.drain(..) {
        println!("{line}");
    }
    while traffic.clock.minutes < end {
        traffic.clock.advance(args.step);
        traffic.update(args.step);
        let events = std::mem::take(&mut traffic.events);
        watcher.observe(&traffic, &events);
        for line in traffic.log.drain(..) {
            println!("{line}");
        }
        max_trains = max_trains.max(traffic.trains.len());
        for pair in traffic.check_overlaps() {
            *overlaps.entry(pair).or_default() += 1;
        }
        // speed limits: the AI trains' speed against the limits in force (1 km/h tolerance)
        for t in traffic.trains.values() {
            if t.driver.is_some() || t.state != State::Running {
                continue;
            }
            let limit = traffic.current_limit(t);
            let over = (t.speed - limit) * 3.6;
            if over > 1.0 {
                over_steps += 1;
                if over > over_max {
                    over_max = over;
                    over_where = format!(
                        "{} train {} ({}) {:.0} km/h at limit {:.0}",
                        traffic.clock,
                        t.id,
                        t.describe(),
                        t.speed * 3.6,
                        limit * 3.6
                    );
                }
            }
        }
        if traffic.clock.minutes >= next_report {
            next_report += report_every;
            let moving = traffic.trains.values().filter(|t| t.speed > 0.1).count();
            let late: Vec<f64> = traffic.trains.values().map(|t| t.delay).collect();
            println!(
                "{}  trains {:3} (moving {:3})  pending {:4}  avg delay {:4.1} min  {}",
                traffic.clock,
                traffic.trains.len(),
                moving,
                traffic.pending.len(),
                late.iter().sum::<f64>() / late.len().max(1) as f64,
                traffic.stats
            );
        }
    }
    let wall = t0.elapsed().as_secs_f64();
    println!(
        "\n{} h simulated in {:.1} s ({:.0}x), step {} s, max {} trains at once",
        args.hours,
        wall,
        args.hours * 3600.0 / wall.max(1e-6),
        args.step,
        max_trains
    );
    println!("stats: {}", traffic.stats);
    println!("signal speeds: {:?}", traffic.layout.signal_speeds.stats);
    println!("overspeed (> 1 km/h): {over_steps} train-steps, max {over_max:.1} km/h {over_where}");
    let mut pairs: Vec<_> = overlaps.iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(a.1));
    println!(
        "overlapping trains: {} pairs{}",
        overlaps.len(),
        if pairs.is_empty() { String::new() } else { format!(" e.g. {:?}", &pairs[..pairs.len().min(3)]) }
    );
    println!("signals at stop for a driver: {}", watcher.findings.len());
    for line in watcher.report(&traffic.map) {
        println!("  {line}");
    }
    println!("{} problems", traffic.problems.len());
    let shown = if args.v { traffic.problems.len() } else { 25 };
    for p in traffic.problems.iter().take(shown) {
        println!("  {p}");
    }
    Ok(overlaps.is_empty())
}

fn main() -> ExitCode {
    match run(Args::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
