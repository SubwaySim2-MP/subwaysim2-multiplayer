//! Compare a recorded singleplayer game with the server's traffic of the same hours.
//!
//!   mp-compare [RECORDING] [--runs 5] [--data-dir data] [-v]
//!
//! RECORDING: any part of a recording made with the export mod (Ctrl+Shift+R in a Sandbox
//! game); by default the newest in the data folder and where the game writes. The server's
//! traffic is run several times with other random numbers: only what none of them does counts.
//! One more run is compared the same way: "by chance" is how much differs between two runs of
//! the same traffic.
//!
//!   mp-compare RECORDING --with OTHER [--with ANOTHER]
//!
//! compares two games instead: what differs there is chance, not the server.

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use mp_server::compare::compare;
use mp_server::gamedata::GameData;
use mp_server::mapdata::MapData;
use mp_server::recording::{self, Recording};
use mp_server::world::recorder::simulate;
use mp_server::{dates, maps};

#[derive(Parser)]
struct Args {
    /// a file of the recording (default: the newest recording)
    recording: Option<PathBuf>,
    /// compare with this recording instead of the server's traffic
    #[arg(long = "with")]
    others: Vec<PathBuf>,
    #[arg(long, default_value = "data")]
    data_dir: PathBuf,
    /// runs of the server's traffic
    #[arg(long, default_value_t = 5)]
    runs: u64,
    /// simulation step in seconds
    #[arg(long, default_value_t = 0.5)]
    step: f64,
    /// places shown of each kind of difference
    #[arg(long, default_value_t = 10)]
    top: usize,
    /// show every place and every case
    #[arg(short)]
    v: bool,
}

fn clock(t: f64) -> String {
    let m = t.rem_euclid(1440.0) as i64;
    format!("{:02}:{:02}", m / 60, m % 60)
}

fn load(path: &std::path::Path) -> Result<Recording, String> {
    let recording = Recording::load(&recording::parts_of(path)?)?;
    let h = &recording.header;
    println!("{}: {} {} {}-{}, {} records", path.display(), h.map, dates::iso(h.day), clock(h.from), clock(recording.to), recording.records.len());
    Ok(recording)
}

fn run(args: Args) -> Result<(), String> {
    let dirs = maps::data_dirs(&args.data_dir);
    let path = args.recording.or_else(|| recording::newest(&dirs)).ok_or("no recording found: make one with Ctrl+Shift+R in a Sandbox game")?;
    let one = load(&path)?;
    let header = one.header.clone();
    if header.savegame {
        println!("Warning: this game was loaded from a savegame, the server starts afresh. Trips will differ.");
    }
    if header.from - header.session_start > 2.0 {
        println!("The game ran {:.0} min before the recording started; the server's traffic starts with the game.", header.from - header.session_start);
    }
    let name = maps::resolve(&header.map, &args.data_dir)?;
    let map_path = maps::find_export(&name, &args.data_dir).ok_or_else(|| format!("no map export for {name}"))?;
    let map = Arc::new(MapData::load(&map_path)?);

    let mut depot_stops = HashSet::new();
    let mut spare = None;
    let mut others: Vec<Recording> = if args.others.is_empty() {
        let data_path = maps::find_data(&name, &args.data_dir).ok_or_else(|| format!("no game data for {name}"))?;
        let mut game = GameData::load(&data_path)?;
        let off_map = game.mark_off_map(&map);
        let game = Arc::new(game);
        println!("Compared with {} runs of the server's traffic", args.runs);
        let runs: Vec<_> = std::thread::scope(|scope| {
            let one_run = |seed| {
                let (map, game, header, off_map) = (map.clone(), game.clone(), &header, off_map.clone());
                scope.spawn(move || simulate(map, game, header, one.to, seed, args.step, off_map))
            };
            let threads: Vec<_> = (1..=args.runs.max(1) + 1).map(one_run).collect();
            threads.into_iter().map(|t| t.join().expect("a run of the traffic failed")).collect()
        });
        runs.into_iter().map(|(recording, depots)| {
            depot_stops.extend(depots);
            recording
        }).collect()
    } else {
        args.others.iter().map(|p| load(p)).collect::<Result<Vec<_>, _>>()?
    };
    if args.others.is_empty() {
        spare = others.pop();
    }
    if let Some(o) = others.iter().find(|o| (o.header.day, &o.header.map) != (header.day, &header.map)) {
        return Err(format!("the recordings are of {} {} and {} {}", header.map, dates::iso(header.day), o.header.map, dates::iso(o.header.day)));
    }
    println!();
    let chance = spare.map(|run| compare(&run, &others, &depot_stops, Some(&map)));
    print!("{}", compare(&one, &others, &depot_stops, Some(&map)).text(args.top, args.v, chance.as_ref()));
    Ok(())
}

fn main() -> ExitCode {
    match run(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
