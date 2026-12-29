//! Are there enough trains for many players? Runs the world of a map without a server, every
//! hour of a day, and counts the trains players could drive (not the background traffic) and
//! those that can be taken over at that moment: they stand at a stop with their doors open,
//! nobody drives them, and their trip goes on for some stops.
//!
//!   mp-trains --map Berlin [--data-dir data] [--date 2026-12-16] [--minutes 20] [--players 32]

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use clap::Parser;
use mp_server::gamedata::GameData;
use mp_server::mapdata::MapData;
use mp_server::world::traffic::{Doors, State, Train};
use mp_server::world::World;
use mp_server::{dates, maps};

const DT: f64 = 0.5;
/// s until the world has settled after its start
const SETTLE: f64 = 300.0;
/// further stops a trip must have to be worth it
const STOPS: usize = 3;

#[derive(Parser)]
struct Args {
    #[arg(long)]
    map: String,
    #[arg(long, default_value = "data")]
    data_dir: PathBuf,
    #[arg(long, default_value = "2026-12-16")]
    date: String,
    /// watched in every hour
    #[arg(long, default_value_t = 20.0)]
    minutes: f64,
    #[arg(long, default_value_t = 32)]
    players: usize,
    /// AI lines, as mp-server's
    #[arg(long, default_value_t = 3)]
    density: i64,
    #[arg(long, default_value_t = 8)]
    threads: usize,
}

struct Hour {
    trains: (usize, usize),
    free: (usize, usize),
    free_sum: usize,
    steps: usize,
    /// different trains that could be taken over in that time
    different: usize,
}

fn can_be_taken(t: &Train) -> bool {
    t.driver.is_none()
        && !t.is_hidden()
        && t.state == State::Dwell
        && t.doors == Doors::Open
        && t.trip().is_some_and(|trip| t.stop_index + STOPS < trip.real.len())
}

fn watch(map: &Arc<MapData>, data: &Arc<GameData>, off_map: &[String], day: i64, hour: usize, args: &Args) -> Hour {
    let mut world = World::new(map.clone(), data.clone(), off_map.to_vec(), day, hour as f64 * 60.0, 1.0, args.density, 1);
    let traffic = &mut world.traffic;
    let mut h = Hour { trains: (usize::MAX, 0), free: (usize::MAX, 0), free_sum: 0, steps: 0, different: 0 };
    let mut seen = std::collections::HashSet::new();
    for step in 0..((SETTLE + args.minutes * 60.0) / DT) as usize {
        traffic.clock.advance(DT);
        traffic.update(DT);
        if (step as f64) * DT < SETTLE {
            continue;
        }
        let trains = traffic.trains.values().filter(|t| !t.is_hidden()).count();
        let mut free = 0;
        for t in traffic.trains.values().filter(|t| can_be_taken(t)) {
            free += 1;
            seen.insert(t.id);
        }
        h.trains = (h.trains.0.min(trains), h.trains.1.max(trains));
        h.free = (h.free.0.min(free), h.free.1.max(free));
        h.free_sum += free;
        h.steps += 1;
    }
    h.different = seen.len();
    h
}

fn run(args: &Args) -> Result<(), String> {
    let map = Arc::new(MapData::load(&maps::find_export(&args.map, &args.data_dir).ok_or("no map export")?)?);
    let mut data = GameData::load(&maps::find_data(&args.map, &args.data_dir).ok_or("no game data")?)?;
    let off_map = data.mark_off_map(&map);
    let data = Arc::new(data);
    let day = dates::parse_iso(&args.date).ok_or("--date: expected YYYY-MM-DD")?;
    let (next, hours) = (AtomicUsize::new(0), Mutex::new(std::collections::BTreeMap::new()));
    std::thread::scope(|s| {
        for _ in 0..args.threads {
            s.spawn(|| loop {
                let hour = next.fetch_add(1, Ordering::Relaxed);
                if hour >= 24 {
                    return;
                }
                let h = watch(&map, &data, &off_map, day, hour, args);
                hours.lock().unwrap().insert(hour, h);
            });
        }
    });
    println!("{} on {}: trains for players, and those free to take at a moment (at least, on average), and in {} min", args.map, args.date, args.minutes);
    for (hour, h) in hours.lock().unwrap().iter() {
        let few = if h.trains.0 < args.players { format!("  fewer than {}", args.players) } else { String::new() };
        println!(
            "{hour:02}:00  {:3}-{:3} trains  free {:2}, {:4.1}  {:3}{few}",
            h.trains.0,
            h.trains.1,
            h.free.0,
            h.free_sum as f64 / h.steps as f64,
            h.different
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(&Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
