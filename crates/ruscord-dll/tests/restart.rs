//! The restart hook, end to end. This program copies itself into a made-up
//! Discord folder and plays every part: Phoenix, Discord's launcher and
//! `ruscord.exe`. Never touches Discord.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ruscord::restart::{install, Setup};

fn main() {
    let exe = std::env::current_exe().unwrap();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match (exe.file_name().unwrap().to_str().unwrap(), args.first().map(String::as_str)) {
        ("Discord.exe", Some("play")) => play(&exe, &args[1..]),
        // Whatever else was started says so, through the caller's own pipe.
        ("Discord.exe" | "ruscord.exe", _) => {
            println!("{}|{}|{}", exe.display(), args.join("|"), std::env::var("RUSCORD_IT").unwrap_or_default());
            std::process::exit(7);
        }
        _ => run(&exe),
    }
}

/// Phoenix: `<home> <ruscord> <program> <arguments>`; `PID` is its own.
fn play(exe: &Path, args: &[String]) {
    let [home, ruscord, program, rest @ ..] = args else { panic!("{args:?}") };
    unsafe { install(Setup { discord: exe.into(), ruscord: ruscord.into(), home: home.into() }) }.unwrap();
    let rest = rest.iter().map(|a| a.replace("PID", &std::process::id().to_string()));
    let child = Command::new(program).args(rest).env("RUSCORD_IT", "kept").stdout(Stdio::piped()).spawn().unwrap();
    let out = child.wait_with_output().unwrap();
    // The caller must be able to use the new process as if it was its own.
    assert_eq!(out.status.code(), Some(7));
    println!("{}|{}", std::process::id(), String::from_utf8(out.stdout).unwrap().trim_end());
}

fn run(me: &Path) {
    let base = std::env::temp_dir().join(format!("ruscord-restart-{} ä", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (root, home) = (base.join("Discord"), base.join("home"));
    let (phoenix, launcher, ruscord) = (root.join(r"phoenix-2.0.1\Discord.exe"), root.join("Discord.exe"), base.join("ruscord.exe"));
    for exe in [&phoenix, &launcher, &ruscord] {
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::copy(me, exe).unwrap();
    }
    std::fs::create_dir_all(&home).unwrap();
    // Its pid, the program that was started, and that one's arguments.
    let play = |program: &PathBuf, args: &[&str]| -> Vec<String> {
        let mut cmd = Command::new(&phoenix);
        cmd.arg("play").args([&home, &ruscord, program]).args(args).env("RUSCORD_HOME", &home);
        let out = cmd.stderr(Stdio::inherit()).output().unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8(out.stdout).unwrap().trim_end().split('|').map(String::from).collect()
    };
    let text = |p: &PathBuf| p.display().to_string();
    let relaunch = ["--phoenix-relaunch", "PID", "--x", "a \"b\\"];
    let untouched = |v: &[String]| {
        assert_eq!(v[1..], [text(&phoenix), "--phoenix-relaunch".into(), v[0].clone(), "--x".into(), "a \"b\\".into(), "kept".into()]);
    };

    // Not installed, although ruscord.exe is there: only the log knows.
    untouched(&play(&phoenix, &relaunch));
    std::fs::write(home.join("install.json"), "{}").unwrap();

    let v = play(&phoenix, &relaunch);
    assert_eq!(v[1..4], [text(&ruscord), "restart".into(), v[0].clone()]);
    assert!(v[4].parse::<u64>().unwrap() > 0, "{v:?}");
    assert_eq!(v[5], "--");
    untouched(&[&v[..1], &v[6..]].concat());

    let update = ["--processStartAndWait", "Discord.exe", "--distribution=phoenix", "--process-start-args", "--a \"b c\""];
    let v = play(&launcher, &update);
    assert_eq!((&v[1], &v[6]), (&text(&ruscord), &text(&launcher)));
    assert_eq!(v[7..12], update);

    let switch = ["--processStartAndWait", "Discord.exe", "--distribution=app"];
    let v = play(&launcher, &switch);
    assert_eq!(v[1], text(&launcher));
    assert_eq!(v[2..5], switch);

    // There, but can't be started; then gone.
    std::fs::write(&ruscord, "not a program").unwrap();
    untouched(&play(&phoenix, &relaunch));
    std::fs::remove_file(&ruscord).unwrap();
    untouched(&play(&phoenix, &relaunch));

    let log = std::fs::read_to_string(home.join("logs").join("ruscord.log")).unwrap();
    assert!(log.contains("Some(Relaunch): --phoenix-relaunch * --x * (left alone: Ruscord isn't installed)"), "{log}");
    assert!(log.contains("(goes to Ruscord)"), "{log}");
    assert!(!log.contains("a \"b") && !log.contains(&text(&base)), "{log}");
    let _ = std::fs::remove_dir_all(&base);
    println!("restart: all parts passed");
}
