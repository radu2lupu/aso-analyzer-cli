//! aso — App Store keyword research CLI for agents.
//!
//! Popularity, difficulty, and opportunity scores for App Store keywords,
//! computed from public Apple endpoints (iTunes Search API, App Store
//! autosuggest, App Store web search SSR). No accounts, no API keys.
//!
//! All output is JSON (one object) on stdout; progress goes to stderr.

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use clap::{Parser, Subcommand};
use serde_json::Value;

use aso_cli::cache::Cache;
use aso_cli::commands::{cmd_rank, cmd_research, cmd_score, cmd_search, cmd_suggest};
use aso_cli::http::{HttpClient, HttpError};

const INTERPRETATION: &str = "\
how to read the numbers:
  popularity   5-100   estimated search demand. relative ordering is reliable;
                       absolute values are estimates (nobody outside Apple has
                       real per-keyword search counts).
  difficulty   1-100   how hard it is to rank top-10 if you target the exact
                       phrase in your title/subtitle. <30 easy, 30-50 doable,
                       50-65 needs traction, >65 dominated by established apps.
  opportunity  0-100   popularity gated by difficulty. sort by this.
  classification       Sweet Spot / Hidden Gem / Good Target = worth targeting.
                       High Competition / Low Volume / Avoid = skip.
  popularity_confidence  high = the term appears in Apple's own autosuggest
                       (real users type it). low = popularity may be inflated
                       by Apple backfilling results with big apps from broader
                       terms; trust difficulty, distrust popularity.

typical workflow:
  aso research \"your niche\"            find candidate keywords, sorted
  aso score \"kw1\" \"kw2\" --apps         deep-dive finalists, see competitors
  aso rank <app_id> \"kw1\" \"kw2\"        baseline your current ranks
  (ship metadata, wait for reindex, re-run rank to measure)
";

#[derive(Parser, Debug)]
#[command(
    name = "aso-cli",
    bin_name = "aso",
    version = env!("CARGO_PKG_VERSION"),
    about = "App Store keyword research from public Apple endpoints: \
             popularity, difficulty, and opportunity scores per keyword. \
             No accounts, no API keys. JSON on stdout, progress on stderr.",
    after_help = INTERPRETATION,
    propagate_version = true
)]
struct Cli {
    /// Two-letter storefront code: us, gb, de, jp... (default: us)
    #[arg(long, global = true, default_value = "us")]
    country: String,

    /// Bypass the 24h response cache and refetch
    #[arg(long, global = true)]
    fresh: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Score one or more keywords (popularity, difficulty, opportunity)
    Score {
        keywords: Vec<String>,
        /// Include the top 10 competing apps per keyword
        #[arg(long)]
        apps: bool,
    },
    /// Apple's autosuggest completions for a term
    Suggest { term: String },
    /// Top App Store results for a term (raw competitor data)
    Search {
        term: String,
        /// Max apps (default: 25)
        #[arg(long, default_value_t = 25)]
        limit: u32,
    },
    /// Expand a seed keyword via autosuggest and rank all candidates
    Research {
        seed: String,
        /// Max keywords to score (default: 30)
        #[arg(long, default_value_t = 30)]
        limit: usize,
        /// Also expand 'seed a'..'seed z' and second-hop suggestions
        #[arg(long)]
        deep: bool,
    },
    /// An app's real App Store search rank for keywords
    Rank {
        /// Numeric App Store id (trackId)
        app_id: i64,
        keywords: Vec<String>,
    },
}

fn main() -> ExitCode {
    let interrupted = Arc::new(AtomicBool::new(false));
    {
        let flag = interrupted.clone();
        let _ = ctrlc::set_handler(move || {
            flag.store(true, Ordering::SeqCst);
            // Match Python's KeyboardInterrupt → exit 130 even mid-request.
            std::process::exit(130);
        });
    }

    let cli = Cli::parse();
    if matches!(
        &cli.command,
        Command::Score { keywords, .. } if keywords.is_empty()
    ) || matches!(
        &cli.command,
        Command::Rank { keywords, .. } if keywords.is_empty()
    ) {
        eprintln!("aso: at least one keyword is required");
        return ExitCode::from(2);
    }

    let cache = Cache::from_env(cli.fresh);
    let client = HttpClient::new(cache);

    let result = run(&client, &cli);
    if interrupted.load(Ordering::SeqCst) {
        return ExitCode::from(130);
    }

    match result {
        Ok(value) => {
            match serde_json::to_string_pretty(&value) {
                Ok(s) => {
                    println!("{s}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("aso: failed to serialize JSON: {e}");
                    ExitCode::from(1)
                }
            }
        }
        Err(HttpError::Status { status, url }) => {
            eprintln!("aso: Apple endpoint returned HTTP {status} for {url}");
            if status == 403 || status == 429 {
                eprintln!(
                    "aso: likely rate-limited; wait a minute and retry \
                     (cached results are unaffected)"
                );
            }
            ExitCode::from(1)
        }
        Err(HttpError::Network(reason)) => {
            eprintln!("aso: network error: {reason}");
            ExitCode::from(1)
        }
        Err(HttpError::Io(e)) => {
            eprintln!("aso: network error: {e}");
            ExitCode::from(1)
        }
    }
}

fn run(client: &HttpClient, cli: &Cli) -> Result<Value, HttpError> {
    match &cli.command {
        Command::Score { keywords, apps } => {
            cmd_score(client, keywords, &cli.country, *apps)
        }
        Command::Suggest { term } => cmd_suggest(client, term, &cli.country),
        Command::Search { term, limit } => {
            cmd_search(client, term, &cli.country, *limit)
        }
        Command::Research { seed, limit, deep } => {
            cmd_research(client, seed, &cli.country, *limit, *deep)
        }
        Command::Rank { app_id, keywords } => {
            cmd_rank(client, *app_id, keywords, &cli.country)
        }
    }
}
