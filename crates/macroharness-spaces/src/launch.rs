//! The launch step of a declared process: `fx-macroharness --declared-launch`, which the supervisor starts in place
//! of the script's interpreter.
//!
//! - **Why a step:** the chain's loader reads the frozen microspace root (of `microprotocol-util`),
//!   and a hub serving many microspaces freezes none
//! - **What it does:** it freezes the root, loads the microspace's chain as an agent with no role gets it, then execs
//!   - a host process: the chain's `[toolbox] python-path`, with `-I SCRIPT ARG ...`
//!   - a sandboxed one: the toolbox's `--declared` mode, with the chain's rules, env and links
//! - **The chain:** `tiers::load`, `config_tiers::merge_settings` and `toolbox::load`, as an agent's start does,
//!   at the tag microharness-config pins, so it has every head guard that tag has
//! - **Never a fallback:** a chain that does not load, or names no python, fails the start with its reason on stderr
//! - **Refusals refuse a sandboxed start:** a chain an agent may not run under is not run under here either
//! - **The exec** keeps the pid and the process group the supervisor started, and its stdin, stdout and stderr

use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

use microharness_config::config::{tiers, toolbox};
use microprotocol_sandbox::{config_tiers, env_lists, policy};
use microprotocol_util::locations::{freeze_microspace, DEFAULT_DOTDIR};
use serde_json::{json, Map, Value};

/// the mode's flag, the first argument
pub const FLAG: &str = "--declared-launch";

/// the command line: `--microspace ROOT --toolbox T [--sandboxed] [--links K] -- SCRIPT ARG ...`
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Args {
    pub microspace: String,
    /// the toolbox's program, for a sandboxed process
    pub toolbox: String,
    pub sandboxed: bool,
    /// the links the hub fenced, as JSON: sandboxed only
    pub links: Option<String>,
    pub script: String,
    pub script_args: Vec<String>,
}

/// what the chain says a process runs under
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    pub python: String,
    pub rules: String,
    pub env: String,
    pub env_lists: String,
    /// the chain's refusals: a sandboxed start fails with them
    pub refusals: Vec<String>,
}

/// the arguments after `--declared-launch`
pub fn parse(argv: &[String]) -> Result<Args, String> {
    let mut args = Args::default();
    let mut rest = argv.iter();
    let mut ended = false;
    while let Some(arg) = rest.next() {
        let mut value = || rest.next().cloned().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--microspace" => args.microspace = value()?,
            "--toolbox" => args.toolbox = value()?,
            "--links" => args.links = Some(value()?),
            "--sandboxed" => args.sandboxed = true,
            "--" => {
                ended = true;
                break;
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    if !ended {
        return Err("no `--` before the script".into());
    }
    args.script = rest.next().cloned().ok_or("no script after `--`")?;
    args.script_args = rest.cloned().collect();
    if !args.microspace.starts_with('/') {
        return Err("--microspace needs an absolute folder".into());
    }
    if !args.script.starts_with('/') {
        return Err("the script must be an absolute path".into());
    }
    if args.sandboxed && args.toolbox.is_empty() {
        return Err("--sandboxed needs --toolbox".into());
    }
    if !args.sandboxed && args.links.is_some() {
        return Err("--links needs --sandboxed".into());
    }
    Ok(args)
}

/// the chain at `root`, which must be frozen: `python-path`, the rules, the env rows and the refusals
pub fn load(root: &Path) -> Result<Chain, String> {
    let dotdir = root.join(DEFAULT_DOTDIR);
    // `tiers::load`, as a session's start reads it: it declares the user's links before a file that is one is read
    // (the macrospace's `config.toml`), which `read_chain` does not; its effects stay in this short-lived process
    let mut problems = Vec::new();
    let (tiers, _) = tiers::load(Some(&dotdir), &mut problems).map_err(|error| format!("the config chain does not load: {error}"))?;
    if !problems.is_empty() {
        return Err(format!("the config chain does not load:\n{}", problems.join("\n")));
    }
    let settings = config_tiers::merge_settings(&tiers);
    let loaded = toolbox::load(&settings, &tiers, &dotdir, false)
        .map_err(|error| format!("the toolbox chain does not load: {error}"))?;
    let python = loaded
        .python
        .clone()
        .ok_or_else(|| loaded.python_problem.clone().unwrap_or_else(|| "the chain names no `[toolbox] python-path`".into()))?;
    Ok(Chain {
        python,
        rules: policy::rules_to_json(&loaded.rules),
        env: env_json(&loaded),
        env_lists: env_lists::lists_to_json(&loaded.env_lists),
        refusals: loaded.refusals.clone(),
    })
}

/// the program and arguments to exec: a refused sandboxed chain gives its refusals instead
pub fn command(args: &Args, chain: &Chain) -> Result<Vec<String>, String> {
    let mut argv: Vec<String> = Vec::new();
    if !args.sandboxed {
        argv.extend([chain.python.clone(), "-I".into(), args.script.clone()]);
        argv.extend(args.script_args.iter().cloned());
        return Ok(argv);
    }
    refused(&chain.refusals)?;
    argv.extend([args.toolbox.clone(), "--declared".into(), args.script.clone(), "--microspace".into(), args.microspace.clone()]);
    argv.extend(["--python", &chain.python, "--rules", &chain.rules, "--env", &chain.env, "--env-lists", &chain.env_lists].map(String::from));
    if let Some(links) = &args.links {
        argv.extend(["--links".into(), links.clone()]);
    }
    argv.push("--".into());
    argv.extend(args.script_args.iter().cloned());
    Ok(argv)
}

/// the mode: returns only when it could not exec, with the exit code
pub fn main(argv: &[String]) -> i32 {
    let fail = |message: String| -> i32 {
        eprintln!("fx-macroharness {FLAG}: {message}");
        2
    };
    let args = match parse(argv) {
        Ok(args) => args,
        Err(message) => return fail(message),
    };
    let root = freeze_microspace(Some(&args.microspace));
    let args = Args { microspace: root.clone(), ..args };
    let chain = match load(Path::new(&root)) {
        Ok(chain) => chain,
        Err(message) => return fail(message),
    };
    let argv = match command(&args, &chain) {
        Ok(argv) => argv,
        Err(message) => return fail(message),
    };
    let error = Command::new(&argv[0]).args(&argv[1..]).exec();
    fail(format!("cannot run {}: {error}", argv[0]))
}

/// the chain's refusals, one per line, as the reason a start fails with
fn refused(refusals: &[String]) -> Result<(), String> {
    match refusals.is_empty() {
        true => Ok(()),
        false => Err(format!("the toolbox chain is refused:\n{}", refusals.join("\n"))),
    }
}

/// the env rows as the toolbox's `--env` takes them
fn env_json(loaded: &toolbox::Toolbox) -> String {
    let rows: Map<String, Value> = loaded.env.iter().map(|(name, entry)| (name.clone(), json!(entry.value))).collect();
    Value::Object(rows).to_string()
}

#[cfg(test)]
mod tests;
