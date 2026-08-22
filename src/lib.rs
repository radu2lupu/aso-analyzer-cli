//! aso-cli library: Apple App Store keyword scoring from public endpoints.

pub mod ads;
pub mod apple;
pub mod bid;
pub mod cache;
pub mod commands;
pub mod http;
pub mod scoring;

pub use ads::{AdsClient, AdsCredentials, AdsError, PopularitySource, SearchTermRow};
pub use apple::{lookup_app, search_apps, ssr_ranking, suggestions, App, AppLookup};
pub use bid::{classify_bid_keyword, cmd_bid, BidCampaign, ClassifyResult};
pub use commands::{
    analyze_keyword, cmd_popularity, cmd_rank, cmd_research, cmd_score, cmd_search, cmd_suggest,
    AnalyzeOptions,
};
pub use http::{HttpClient, HttpError};
pub use scoring::{
    classify, difficulty_score, opportunity_score, popularity_score, DifficultyBreakdown,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
