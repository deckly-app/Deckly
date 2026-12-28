//! The program of a test plugin. It does what the short script behind its own
//! last byte says, in the few shell words that the tests use, so the same
//! tests run where there is no `/bin/sh`. Compiled by `mod.rs` next to it,
//! with nothing but the standard library; never part of Deckly.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio, exit};
use std::time::{Duration, Instant};

/// Stands between the program and its script.
const MARK: &[u8] = b"\n#!deckly-test-plugin\n";
/// The first argument of the process that `hold` leaves behind.
const HOLD: &str = "--hold";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == HOLD) {
        return hold(&args[2], &args[3]);
    }
    let program = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    let at = program.windows(MARK.len()).rposition(|w| w == MARK);
    let script = &program[at.expect("a script") + MARK.len()..];
    let script = std::str::from_utf8(script).unwrap();
    for line in script.lines().filter(|l| !l.starts_with('#')) {
        for list in split(line, ";") {
            run_list(&list, &args);
        }
    }
}

/// Splits outside of quotes.
fn split(text: &str, at: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut quote = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if quote.is_none() && rest.starts_with(at) {
            parts.push(String::new());
            rest = &rest[at.len()..];
            continue;
        }
        match quote {
            Some(q) if q == c => quote = None,
            None if c == '\'' || c == '"' => quote = Some(c),
            _ => {}
        }
        parts.last_mut().unwrap().push(c);
        rest = &rest[c.len_utf8()..];
    }
    parts
}

/// One command, or two with `&&` or `||` between them.
fn run_list(list: &str, args: &[String]) {
    for (between, wanted) in [("&&", true), ("||", false)] {
        if let [first, second] = &split(list, between)[..] {
            if run(first, args) == wanted {
                run(second, args);
            }
            return;
        }
    }
    run(list, args);
}

/// Splits a command into words, without their quotes and with the arguments
/// of the program and its process ID filled in.
fn words(command: &str, args: &[String]) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), _) if q == c => quote = None,
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, ' ') => words.extend(word.take()),
            (None, '>') => {
                words.extend(word.take());
                let twice = chars.next_if_eq(&'>').is_some();
                words.push(if twice { ">>" } else { ">" }.into());
            }
            (None | Some('"'), '$') => {
                let value = match chars.next() {
                    Some('$') => std::process::id().to_string(),
                    Some('@') => args[1..].join(" "),
                    Some(n) => args[n.to_digit(10).unwrap() as usize].clone(),
                    None => panic!("a lone $"),
                };
                word.get_or_insert_default().push_str(&value);
            }
            _ => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

/// Runs one command; whether it worked.
fn run(command: &str, args: &[String]) -> bool {
    let mut words = words(command, args);
    let mut out: Box<dyn Write> = Box::new(std::io::stdout());
    if let Some(at) = words.iter().position(|w| w == ">" || w == ">>") {
        let append = words[at] == ">>";
        out = match words[at + 1].as_str() {
            "/dev/null" => Box::new(std::io::sink()),
            path => {
                let mut options = OpenOptions::new();
                options.create(true).append(append);
                options.write(true).truncate(!append);
                Box::new(options.open(path).unwrap())
            }
        };
        words.drain(at..);
    }
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let done = |result: std::io::Result<()>| result.is_ok();
    match &words[..] {
        [] => true,
        ["exec", ..] => {
            let line = command.trim_start().trim_start_matches("exec");
            exit(if run(line, args) { 0 } else { 1 })
        }
        ["echo", text @ ..] => {
            // In one piece: others may write to the same file.
            let line = format!("{}\n", text.join(" "));
            done(out.write_all(line.as_bytes()).and_then(|()| out.flush()))
        }
        // From Deckly until it closes the input.
        ["cat"] => {
            let mut input = std::io::stdin();
            let mut bytes = [0; 4096];
            while let Ok(n @ 1..) = input.read(&mut bytes) {
                out.write_all(&bytes[..n]).unwrap();
                out.flush().unwrap();
            }
            true
        }
        ["cat", files @ ..] => files.iter().all(|file| {
            let bytes = std::fs::read(file).unwrap();
            done(out.write_all(&bytes).and_then(|()| out.flush()))
        }),
        ["exit", code] => exit(code.parse().unwrap()),
        ["sleep", seconds] => {
            std::thread::sleep(Duration::from_secs_f64(seconds.parse().unwrap()));
            true
        }
        ["touch", file] => done(
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(file)
                .map(drop),
        ),
        ["mkdir", dir] => done(std::fs::create_dir(dir)),
        ["rmdir", dir] => done(std::fs::remove_dir(dir)),
        ["mv", from, to] => done(std::fs::rename(from, to)),
        ["[", "-e", path, "]"] => Path::new(path).exists(),
        ["export", values @ ..] => {
            for (name, value) in values.iter().filter_map(|v| v.split_once('=')) {
                // SAFETY: this program has a single thread.
                unsafe { std::env::set_var(name, value) };
            }
            true
        }
        // Not a shell word: leaves a process behind that keeps `file` open
        // until `until` exists.
        ["hold", file, until] => {
            let mut child = Command::new(std::env::current_exe().unwrap());
            // It shares this program's output, as any program does that is
            // started without a thought about it.
            child.args([HOLD, file, until]).stdin(Stdio::null());
            child.spawn().unwrap();
            while !Path::new(&format!("{until}.held")).exists() {
                std::thread::sleep(Duration::from_millis(5));
            }
            true
        }
        [program, rest @ ..] if Path::new(program).is_absolute() => {
            let status = Command::new(program).args(rest).status().unwrap();
            status.success()
        }
        other => panic!("not a word of the test plugin: {other:?}"),
    }
}

fn hold(file: &str, until: &str) {
    let _open = File::open(file).unwrap();
    std::fs::write(format!("{until}.held"), std::process::id().to_string()).unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end && !Path::new(until).exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
}
