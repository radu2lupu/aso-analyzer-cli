//! aso — App Store keyword research CLI for agents.
//!
//! Popularity, difficulty, and opportunity scores for App Store keywords,
//! computed from public Apple endpoints (iTunes Search API, App Store
//! autosuggest, App Store web search SSR). No accounts, no API keys required.
//! When Apple Ads Platform API credentials are present, official search-term
//! popularity is used when the term appears in Apple's genre report.
//!
//! All output is JSON (one object) on stdout; progress goes to stderr.

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use clap::{Parser, Subcommand};
use serde_json::Value;

use aso_cli::ads::{AdsClient, AdsCredentials};
use aso_cli::bid::cmd_bid;
use aso_cli::cache::Cache;
use aso_cli::commands::{
    cmd_popularity, cmd_rank, cmd_research, cmd_score, cmd_search, cmd_suggest,
};
use aso_cli::http::{HttpClient, HttpError};

const INTERPRETATION: &str = "\
how to read the numbers:
  popularity   5-100   search demand used for opportunity. derived from public
                       iTunes data unless Apple Ads credentials are set and the
                       term appears in the Platform API search-term popularity
                       report (then this is Apple's searchPopularity1to100).
  popularity_source    \"apple\" (official Platform API) or \"derived\" (no-key).
  apple_search_popularity  Apple's 1-100 score when present; null otherwise.
  difficulty   1-100   how hard it is to rank top-10 if you target the exact
                       phrase in your title/subtitle. <30 easy, 30-50 doable,
                       50-65 needs traction, >65 dominated by established apps.
  opportunity  0-100   popularity gated by difficulty. sort by this.
  classification       Sweet Spot / Hidden Gem / Good Target = worth targeting.
                       High Competition / Low Volume / Avoid = skip.
  popularity_confidence  high = official Apple score, or the term appears in
                       Apple's own autosuggest (real users type it). low =
                       derived popularity may be inflated by Apple backfilling
                       results; trust difficulty, distrust popularity.

typical workflow:
  aso research \"your niche\"            find candidate keywords, sorted
  aso score \"kw1\" \"kw2\" --apps         deep-dive finalists, see competitors
  aso rank <app_id> \"kw1\" \"kw2\"        baseline your current ranks
  aso popularity \"kw1\" \"kw2\"           official Apple scores (Ads creds required)
  aso bid <app_id> [seeds...]          paid Apple Search Ads keyword list
  (ship metadata, wait for reindex, re-run rank to measure)

paid vs organic:
  organic research never targets someone else's brand in metadata, and skips
  your own brand name. aso bid is the opposite for paid Brand: always include
  your app/company name as Brand/EXACT. High organic difficulty is not a skip
  rule. Competitor campaigns are official. Discovery uses those terms as BROAD
  plus an empty Search Match ad group; exact keywords become exact negatives.
";

#[derive(Parser, Debug)]
#[command(
    name = "aso-cli",
    bin_name = "aso",
    version = env!("CARGO_PKG_VERSION"),
    about = "App Store keyword research from public Apple endpoints: \
             popularity, difficulty, and opportunity scores per keyword. \
             No accounts required; optional Apple Ads Platform API credentials \
             supply official search-term popularity. JSON on stdout, progress on stderr.",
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

    /// App Store genre for Apple Ads search-term popularity
    /// (e.g. PRODUCTIVITY_UTILITIES, FOOD_DRINK). When omitted, inferred
    /// from iTunes search results and mapped to the Platform API allow-list.
    #[arg(long, global = true)]
    genre: Option<String>,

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
    /// Official Apple Ads search-term popularity (requires Ads API credentials)
    Popularity { terms: Vec<String> },
    /// Paid Apple Search Ads keyword selection (Brand / Category / Competitor / Discovery)
    Bid {
        /// Numeric App Store id (trackId / adamId)
        app_id: i64,
        /// Optional feature seeds to expand (title is always used)
        seeds: Vec<String>,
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
    ) || matches!(
        &cli.command,
        Command::Popularity { terms } if terms.is_empty()
    ) {
        eprintln!("aso: at least one keyword is required");
        return ExitCode::from(2);
    }

    if matches!(cli.command, Command::Popularity { .. }) && AdsCredentials::from_env().is_none() {
        match AdsCredentials::from_env_strict() {
            Err(e) => {
                eprintln!("aso: {e}");
                eprintln!(
                    "aso: `popularity` needs Apple Ads Platform API credentials.\n\
                     aso: create an API key in Apple Ads → Account Settings → API,\n\
                     aso: then set APPLE_ADS_CLIENT_ID, APPLE_ADS_TEAM_ID,\n\
                     aso: APPLE_ADS_KEY_ID, APPLE_ADS_PRIVATE_KEY (or\n\
                     aso: APPLE_ADS_PRIVATE_KEY_PATH to a .p8), and\n\
                     aso: APPLE_ADS_AD_ACCOUNT_ID (or APPLE_ADS_ORG_ID).\n\
                     aso: research/score still work without credentials."
                );
            }
            Ok(_) => {}
        }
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
        Err(HttpError::Other(msg)) => {
            eprintln!("aso: {msg}");
            ExitCode::from(1)
        }
    }
}

fn run(client: &HttpClient, cli: &Cli) -> Result<Value, HttpError> {
    let ads = AdsClient::from_env();
    let ads_ref = ads.as_ref();
    let genre = cli.genre.as_deref();
    match &cli.command {
        Command::Score { keywords, apps } => {
            cmd_score(client, ads_ref, keywords, &cli.country, *apps, genre)
        }
        Command::Suggest { term } => cmd_suggest(client, term, &cli.country),
        Command::Search { term, limit } => {
            cmd_search(client, term, &cli.country, *limit)
        }
        Command::Research { seed, limit, deep } => {
            cmd_research(client, ads_ref, seed, &cli.country, *limit, *deep, genre)
        }
        Command::Rank { app_id, keywords } => {
            cmd_rank(client, *app_id, keywords, &cli.country)
        }
        Command::Popularity { terms } => {
            let ads = ads.ok_or_else(|| {
                HttpError::Other("Apple Ads credentials are required for `popularity`".into())
            })?;
            cmd_popularity(client, &ads, terms, &cli.country, genre)
        }
        Command::Bid { app_id, seeds } => {
            cmd_bid(client, ads_ref, *app_id, seeds, &cli.country, genre)
        }
    }
}
