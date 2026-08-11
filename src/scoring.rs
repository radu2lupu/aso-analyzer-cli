//! Scoring — popularity (6 signals), difficulty (7 factors), opportunity, classify.
//!
//! Faithful port of the RespectASO-derived logic from the original Python CLI.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::Serialize;
use std::sync::OnceLock;

use crate::apple::App;

fn tokenize(text: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"[^\W_]+").expect("tokenize regex"));
    re.find_iter(&text.to_lowercase())
        .map(|m| m.as_str().to_string())
        .collect()
}

/// Smooth log interpolation between (threshold, score) calibration points;
/// linear from 0 to the first band, `ceiling` above the last.
pub fn log_interp(value: f64, bands: &[(f64, f64)], ceiling: f64) -> f64 {
    if value <= 0.0 {
        return 0.0;
    }
    if value >= bands[bands.len() - 1].0 {
        return ceiling;
    }
    for (i, &(threshold, score)) in bands.iter().enumerate() {
        if value < threshold {
            if i == 0 {
                return (value / threshold) * score;
            }
            let (prev_t, prev_s) = bands[i - 1];
            let ratio = (value / prev_t).ln() / (threshold / prev_t).ln();
            return prev_s + ratio * (score - prev_s);
        }
    }
    ceiling
}

pub fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut s = values.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = s.len();
    if n % 2 == 1 {
        s[n / 2]
    } else {
        (s[n / 2 - 1] + s[n / 2]) / 2.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TitleEvidence {
    pub exact: bool,
    pub all_words: bool,
    pub evidence: f64,
}

/// Match hierarchy: exact phrase > all words (any order) > partial.
pub fn title_evidence(keyword: &str, title: &str) -> TitleEvidence {
    let kw = keyword.to_lowercase();
    let kw = kw.trim();
    let title_lower = title.to_lowercase();
    let kw_tokens: HashSet<String> = tokenize(kw).into_iter().collect();
    let title_tokens_list = tokenize(&title_lower);
    let title_tokens: HashSet<String> = title_tokens_list.iter().cloned().collect();

    if kw_tokens.is_empty() || title_tokens.is_empty() {
        return TitleEvidence {
            exact: false,
            all_words: false,
            evidence: 0.0,
        };
    }

    let exact = title_lower.contains(kw);
    let all_words = kw_tokens.is_subset(&title_tokens);
    let overlap = kw_tokens.intersection(&title_tokens).count() as f64 / kw_tokens.len() as f64;

    let mut proximity = 0.0;
    if all_words && kw_tokens.len() > 1 {
        let positions: Vec<usize> = kw_tokens
            .iter()
            .filter_map(|t| title_tokens_list.iter().position(|x| x == t))
            .collect();
        if !positions.is_empty() {
            let span = (positions.iter().max().unwrap() - positions.iter().min().unwrap() + 1)
                .max(1);
            proximity = (kw_tokens.len() as f64 / span as f64).min(1.0);
        }
    }

    let evidence = if exact {
        1.0
    } else if all_words {
        0.85 + 0.15 * proximity
    } else {
        (overlap * 0.5).min(0.5)
    };

    TitleEvidence {
        exact,
        all_words,
        evidence,
    }
}

/// Keyword is a brand if all its tokens appear in the #1 app's seller name
/// (with a strong-field check when the leader is weak).
pub fn is_brand(keyword: &str, apps: &[App]) -> bool {
    let kw_tokens: HashSet<String> = tokenize(keyword).into_iter().collect();
    if kw_tokens.is_empty() || apps.is_empty() {
        return false;
    }
    let leader = &apps[0];
    let seller_tokens: HashSet<String> = tokenize(&leader.seller).into_iter().collect();
    if seller_tokens.is_empty() || !kw_tokens.is_subset(&seller_tokens) {
        return false;
    }
    if leader.ratings >= 1_000 {
        return true;
    }
    let leader_seller = leader.seller.trim().to_lowercase();
    let independent: Vec<&App> = apps
        .iter()
        .skip(1)
        .filter(|a| a.seller.trim().to_lowercase() != leader_seller)
        .take(4)
        .collect();
    if independent.is_empty() {
        return false;
    }
    let ratings: Vec<f64> = independent.iter().map(|a| a.ratings as f64).collect();
    median(&ratings) >= 10_000.0
}

/// Estimate search popularity 5-100 from the competitor landscape.
pub fn popularity_score(apps: &[App], keyword: &str) -> Option<i32> {
    if apps.is_empty() {
        return None;
    }
    let n = apps.len();
    let kw = keyword.to_lowercase();
    let kw = kw.trim();
    let word_count = kw.split_whitespace().count().max(1);

    // 1. Result count (0-25)
    let mut result_score = (n as f64 * 2.5).min(25.0);

    // 2. Leader strength (0-30)
    let top_half_n = (n / 2).max(1);
    let max_reviews = apps[..top_half_n]
        .iter()
        .map(|a| a.ratings)
        .max()
        .unwrap_or(0) as f64;
    let mut leader_score = log_interp(
        max_reviews,
        &[
            (10.0, 1.0),
            (100.0, 5.0),
            (1_000.0, 10.0),
            (10_000.0, 17.0),
            (100_000.0, 24.0),
            (1_000_000.0, 30.0),
        ],
        30.0,
    );

    // 3. Title match density (0-20) + exact-phrase counting
    let mut title_matches = 0usize;
    let mut exact_matches = 0usize;
    let mut relevance_sum = 0.0;
    for a in apps {
        let ev = title_evidence(kw, &a.title);
        relevance_sum += ev.evidence;
        if ev.exact {
            title_matches += 1;
            exact_matches += 1;
        } else if ev.all_words {
            title_matches += 1;
        }
    }
    let mut title_score = ((title_matches as f64 / n as f64) * 40.0).min(20.0);

    // 4. Market depth (0-10)
    let ratings: Vec<f64> = apps.iter().map(|a| a.ratings as f64).collect();
    let mut depth_score = log_interp(
        median(&ratings),
        &[
            (10.0, 0.5),
            (100.0, 3.0),
            (1_000.0, 5.0),
            (10_000.0, 8.0),
            (50_000.0, 10.0),
        ],
        10.0,
    );

    // 5. Specificity penalty (0 to -28)
    let sp: [(usize, f64); 6] = [
        (1, 0.0),
        (2, -3.0),
        (3, -8.0),
        (4, -15.0),
        (5, -22.0),
        (6, -28.0),
    ];
    let specificity = if word_count >= 6 {
        -28.0
    } else {
        let mut specificity = 0.0;
        for w in sp.windows(2) {
            let (lo_w, lo_v) = w[0];
            let (hi_w, hi_v) = w[1];
            if word_count >= lo_w && word_count <= hi_w {
                let t = (word_count - lo_w) as f64 / (hi_w - lo_w) as f64;
                specificity = lo_v + t * (hi_v - lo_v);
                break;
            }
        }
        specificity
    };

    // 6. Exact phrase bonus (0-15)
    let mut exact_bonus = ((exact_matches as f64 / n as f64) * 50.0).min(15.0);

    // Ratio signals dampened below n=10
    let dampening = (n as f64 / 10.0).min(1.0);
    title_score *= dampening;
    exact_bonus *= dampening;

    // Backfill awareness
    let relevance = ((relevance_sum / n as f64) * 2.6).clamp(0.3, 1.0);
    result_score *= relevance;
    leader_score *= relevance;
    depth_score *= relevance;

    let total = (result_score + leader_score + title_score + depth_score + specificity + exact_bonus)
        as i32; // truncates toward zero like Python int()
    Some(total.clamp(5, 100))
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DifficultyBreakdown {
    pub rating_volume: f64,
    pub review_velocity: f64,
    pub dominant_players: f64,
    pub rating_quality: f64,
    pub market_age: f64,
    pub publisher_diversity: f64,
    pub title_relevance: f64,
    pub median_ratings: i64,
    pub leader_ratings: i64,
    pub title_match_count: usize,
    pub is_brand_keyword: bool,
    pub override_reason: Option<String>,
}

// Custom serialize field name "override" (Rust keyword)
impl DifficultyBreakdown {
    fn to_json_value(&self) -> serde_json::Value {
        serde_json::json!({
            "rating_volume": round1(self.rating_volume),
            "review_velocity": round1(self.review_velocity),
            "dominant_players": round1(self.dominant_players),
            "rating_quality": round1(self.rating_quality),
            "market_age": round1(self.market_age),
            "publisher_diversity": round1(self.publisher_diversity),
            "title_relevance": round1(self.title_relevance),
            "median_ratings": self.median_ratings,
            "leader_ratings": self.leader_ratings,
            "title_match_count": self.title_match_count,
            "is_brand_keyword": self.is_brand_keyword,
            "override": self.override_reason,
        })
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn parse_apple_date(s: &str) -> Option<DateTime<Utc>> {
    if s.is_empty() {
        return None;
    }
    let normalized = if s.ends_with('Z') {
        s.replace('Z', "+00:00")
    } else {
        s.to_string()
    };
    DateTime::parse_from_rfc3339(&normalized)
        .or_else(|_| DateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S%z"))
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// Keyword difficulty 1-100 with sub-score breakdown.
pub fn difficulty_score(apps: &[App], keyword: &str) -> (i32, serde_json::Value) {
    if apps.is_empty() {
        return (0, serde_json::json!({}));
    }
    let n = apps.len();
    let kw = keyword.to_lowercase();
    let kw = kw.trim();
    let now = Utc::now();
    let rating_counts: Vec<i64> = apps.iter().map(|a| a.ratings).collect();

    // Rating volume (30%)
    let median_ratings = median(&rating_counts.iter().map(|&r| r as f64).collect::<Vec<_>>());
    let rating_volume = log_interp(
        median_ratings,
        &[
            (50.0, 5.0),
            (200.0, 15.0),
            (500.0, 30.0),
            (2_000.0, 50.0),
            (5_000.0, 65.0),
            (10_000.0, 78.0),
            (25_000.0, 88.0),
            (100_000.0, 95.0),
        ],
        100.0,
    );

    // Review velocity (10%)
    let mut velocities = Vec::new();
    for a in apps {
        if !a.released.is_empty() && a.ratings > 0 {
            if let Some(released) = parse_apple_date(&a.released) {
                let years = (now - released).num_days() as f64 / 365.25;
                velocities.push(a.ratings as f64 / years.max(0.5));
            }
        }
    }
    let review_velocity = if velocities.is_empty() {
        50.0
    } else {
        log_interp(
            median(&velocities),
            &[
                (10.0, 5.0),
                (50.0, 15.0),
                (200.0, 30.0),
                (1_000.0, 50.0),
                (5_000.0, 70.0),
                (20_000.0, 85.0),
                (50_000.0, 95.0),
            ],
            100.0,
        )
    };

    // Dominant players (20%)
    let top_half_size = (n / 2).max(1);
    let log_ceiling = 10_000_000f64.log10();
    let mut dominance_total = 0.0;
    for (i, &r) in rating_counts.iter().enumerate() {
        if r > 0 {
            let weight = if i < top_half_size { 2.0 } else { 1.0 };
            dominance_total += ((r as f64).max(1.0).log10() / log_ceiling).min(1.0) * weight;
        }
    }
    let weight_sum = 2.0 * top_half_size as f64 + (n.saturating_sub(top_half_size)) as f64;
    let mut dominant_players = ((dominance_total / weight_sum) * 100.0).min(100.0);

    // Rating quality (10%)
    let weighted: Vec<(f64, f64)> = apps
        .iter()
        .filter(|a| a.stars > 0.0 && a.ratings > 0)
        .map(|a| (a.stars, (1.0 + a.ratings as f64).ln())) // log1p
        .collect();
    let avg_quality = if weighted.is_empty() {
        0.0
    } else {
        let num: f64 = weighted.iter().map(|(s, w)| s * w).sum();
        let den: f64 = weighted.iter().map(|(_, w)| w).sum();
        num / den
    };
    let quality_bands: [(f64, f64); 7] = [
        (0.0, 0.0),
        (3.0, 20.0),
        (3.5, 35.0),
        (4.0, 50.0),
        (4.3, 70.0),
        (4.5, 85.0),
        (5.0, 100.0),
    ];
    let mut rating_quality = if avg_quality >= 5.0 { 100.0 } else { 0.0 };
    for w in quality_bands.windows(2) {
        let (lo_t, lo_s) = w[0];
        let (hi_t, hi_s) = w[1];
        if avg_quality >= lo_t && avg_quality < hi_t {
            rating_quality = lo_s + (avg_quality - lo_t) / (hi_t - lo_t) * (hi_s - lo_s);
            break;
        }
    }

    // Market age (10%)
    let mut ages = Vec::new();
    for a in apps {
        if let Some(released) = parse_apple_date(&a.released) {
            ages.push((now - released).num_days() as f64 / 365.25);
        }
    }
    let mut market_age = if ages.is_empty() {
        50.0
    } else {
        let avg_age = ages.iter().sum::<f64>() / ages.len() as f64;
        let age_bands: [(f64, f64); 7] = [
            (0.5, 10.0),
            (1.0, 20.0),
            (2.0, 35.0),
            (3.0, 50.0),
            (5.0, 70.0),
            (8.0, 85.0),
            (10.0, 100.0),
        ];
        let mut market_age = if avg_age >= 10.0 { 100.0 } else { 0.0 };
        for (i, &(threshold, score)) in age_bands.iter().enumerate() {
            if avg_age < threshold {
                if i == 0 {
                    market_age = (avg_age / threshold) * score;
                } else {
                    let (prev_t, prev_s) = age_bands[i - 1];
                    market_age =
                        prev_s + (avg_age - prev_t) / (threshold - prev_t) * (score - prev_s);
                }
                break;
            }
        }
        market_age
    };

    // Publisher diversity (10%)
    let unique_publishers = apps
        .iter()
        .filter(|a| !a.seller.is_empty())
        .map(|a| a.seller.to_lowercase())
        .collect::<HashSet<_>>()
        .len();
    let mut publisher_diversity = ((unique_publishers as f64 / n as f64) * 100.0).min(100.0);

    // Title relevance (10%)
    let mut title_match_count = 0usize;
    let mut relevance_sum = 0.0;
    for a in apps {
        let ev = title_evidence(kw, &a.title);
        relevance_sum += ev.evidence;
        if ev.exact || ev.all_words {
            title_match_count += 1;
        }
    }
    let mut title_relevance = ((title_match_count as f64 / n as f64) * 100.0).min(100.0);

    // Small-sample + backfill dampening
    let sample_dampening = (n as f64 / 10.0).min(1.0);
    publisher_diversity *= sample_dampening;
    title_relevance *= sample_dampening;
    dominant_players *= sample_dampening;
    rating_quality *= sample_dampening;
    let relevance = ((relevance_sum / n as f64) * 2.6).clamp(0.3, 1.0);
    publisher_diversity *= relevance;
    rating_quality *= relevance;
    market_age *= relevance;

    let mut total = (rating_volume * 0.30
        + review_velocity * 0.10
        + dominant_players * 0.20
        + rating_quality * 0.10
        + market_age * 0.10
        + publisher_diversity * 0.10
        + title_relevance * 0.10) as i32;
    total = total.clamp(1, 100);

    // Post-processing
    let mut override_reason: Option<String> = None;
    let leader_reviews = rating_counts[0];
    let match_ratio = title_match_count as f64 / n as f64;
    let brand = is_brand(kw, apps);

    let small_caps: &[(usize, i32)] = &[(1, 10), (2, 20), (3, 31), (4, 40)];
    for &(sz, cap) in small_caps {
        if n == sz && total > cap {
            total = cap;
            override_reason = Some("small_result_set".into());
        }
    }

    if !kw.is_empty() && n >= 2 && !brand && leader_reviews < 1_000 {
        let leader_cap =
            (15.0 + 35.0 * ((leader_reviews + 1) as f64).log10() / 1001f64.log10()) as i32;
        if total > leader_cap {
            total = if match_ratio > 0.2 {
                leader_cap + ((total - leader_cap) as f64 * match_ratio) as i32
            } else {
                leader_cap
            };
            override_reason = Some("weak_leader".into());
        }
        if match_ratio < 0.2 {
            let ratio_factor = (0.6 + 2.0 * match_ratio).min(1.0);
            let leader_factor = ((leader_reviews + 1) as f64).log10() / 1001f64.log10();
            let discount = ratio_factor + (1.0 - ratio_factor) * leader_factor;
            total = ((total as f64) * discount).max(1.0) as i32;
            if override_reason.is_none() {
                override_reason = Some("backfill_discount".into());
            }
        }
    }

    let breakdown = DifficultyBreakdown {
        rating_volume,
        review_velocity,
        dominant_players,
        rating_quality,
        market_age,
        publisher_diversity,
        title_relevance,
        median_ratings: median_ratings as i64,
        leader_ratings: leader_reviews,
        title_match_count,
        is_brand_keyword: brand,
        override_reason,
    };
    (total, breakdown.to_json_value())
}

/// Popularity → estimated daily searches (US baseline), for opportunity.
const POP_TO_SEARCHES: [(i32, f64); 20] = [
    (5, 1.0),
    (10, 3.0),
    (15, 5.0),
    (20, 10.0),
    (25, 20.0),
    (30, 35.0),
    (35, 55.0),
    (40, 90.0),
    (45, 140.0),
    (50, 200.0),
    (55, 290.0),
    (60, 400.0),
    (65, 550.0),
    (70, 750.0),
    (75, 1_100.0),
    (80, 2_000.0),
    (85, 4_000.0),
    (90, 8_000.0),
    (95, 16_000.0),
    (100, 32_000.0),
];

pub fn daily_searches(popularity: Option<i32>) -> f64 {
    let Some(popularity) = popularity else {
        return 0.0;
    };
    if popularity <= 0 {
        return 0.0;
    }
    let pts = &POP_TO_SEARCHES;
    if popularity <= pts[0].0 {
        return pts[0].1 * popularity as f64 / pts[0].0 as f64;
    }
    for w in pts.windows(2) {
        let (p0, s0) = w[0];
        let (p1, s1) = w[1];
        if popularity <= p1 {
            return s0 + (popularity - p0) as f64 / (p1 - p0) as f64 * (s1 - s0);
        }
    }
    pts[pts.len() - 1].1
}

/// volume(log-normalized searches) x quadratic difficulty gate x 100
pub fn opportunity_score(popularity: Option<i32>, difficulty: i32) -> i32 {
    let Some(pop) = popularity else {
        return 0;
    };
    if pop == 0 {
        return 0;
    }
    let searches = daily_searches(Some(pop));
    if searches <= 0.0 {
        return 0;
    }
    let volume = (1.0_f64 + searches).log10() / (1.0_f64 + 32_000.0).log10();
    let gate = 1.0 - (difficulty as f64 / 100.0).powi(2);
    ((volume * gate * 100.0) as i32).clamp(0, 100)
}

pub fn classify(popularity: Option<i32>, difficulty: i32) -> &'static str {
    let Some(popularity) = popularity else {
        return "No Data";
    };
    let opp = opportunity_score(Some(popularity), difficulty);
    if popularity >= 40 && difficulty <= 40 {
        return "Sweet Spot";
    }
    if (25..40).contains(&popularity) && difficulty <= 30 && opp >= 30 {
        return "Hidden Gem";
    }
    if popularity < 15 {
        return "Low Volume";
    }
    if difficulty >= 65 {
        return "High Competition";
    }
    if opp >= 55 {
        return "Good Target";
    }
    if opp <= 25 {
        return "Avoid";
    }
    "Moderate"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(title: &str, seller: &str, ratings: i64, stars: f64, released: &str) -> App {
        App {
            id: Some(1),
            title: title.into(),
            seller: seller.into(),
            genre: "Productivity".into(),
            ratings,
            stars,
            released: released.into(),
            updated: released.into(),
            price: 0.0,
            bundle_id: "com.example.app".into(),
        }
    }

    #[test]
    fn log_interp_edges() {
        let bands = [(10.0, 1.0), (100.0, 5.0), (1000.0, 10.0)];
        assert_eq!(log_interp(0.0, &bands, 10.0), 0.0);
        assert_eq!(log_interp(1000.0, &bands, 10.0), 10.0);
        assert_eq!(log_interp(5.0, &bands, 10.0), 0.5);
    }

    #[test]
    fn median_even_odd() {
        assert_eq!(median(&[1.0, 2.0, 3.0]), 2.0);
        assert_eq!(median(&[1.0, 2.0, 3.0, 4.0]), 2.5);
        assert_eq!(median(&[]), 0.0);
    }

    #[test]
    fn title_evidence_exact_and_all_words() {
        let ev = title_evidence("habit tracker", "Best Habit Tracker Pro");
        assert!(ev.exact);
        assert!((ev.evidence - 1.0).abs() < 1e-9);

        let ev2 = title_evidence("habit tracker", "Daily Tracker Habit Pro");
        assert!(!ev2.exact);
        assert!(ev2.all_words);
        assert!(ev2.evidence >= 0.85);
    }

    #[test]
    fn empty_apps_popularity_none() {
        assert_eq!(popularity_score(&[], "x"), None);
        let (d, b) = difficulty_score(&[], "x");
        assert_eq!(d, 0);
        assert_eq!(b, serde_json::json!({}));
    }

    #[test]
    fn small_result_set_caps_difficulty() {
        // One mega-app would score high before the n=1 cap of 10.
        let apps = vec![app(
            "Tiny Journal",
            "Acme Inc",
            5_000_000,
            4.9,
            "2010-01-01T00:00:00Z",
        )];
        let (d, b) = difficulty_score(&apps, "tiny journal");
        assert_eq!(d, 10);
        assert_eq!(b["override"], "small_result_set");
    }

    #[test]
    fn brand_keyword_detection() {
        let apps = vec![
            app("Spotify", "Spotify AB", 5_000_000, 4.8, "2008-07-01T00:00:00Z"),
            app("Other Music", "Other Co", 100, 4.0, "2020-01-01T00:00:00Z"),
        ];
        assert!(is_brand("spotify", &apps));
    }

    #[test]
    fn opportunity_and_classify_sweet_spot() {
        // pop 40, diff 18 → Sweet Spot
        assert_eq!(classify(Some(40), 18), "Sweet Spot");
        let opp = opportunity_score(Some(40), 18);
        assert!(opp > 0);
    }

    #[test]
    fn daily_searches_table() {
        assert!((daily_searches(Some(5)) - 1.0).abs() < 1e-9);
        assert!((daily_searches(Some(100)) - 32_000.0).abs() < 1e-6);
        assert_eq!(daily_searches(None), 0.0);
    }

    #[test]
    fn popularity_bounds_and_specificity() {
        // Many strong title-matching apps → high popularity, still clamped
        let mut apps = Vec::new();
        for i in 0..20 {
            apps.push(app(
                "Pantry Tracker",
                &format!("Pub {i}"),
                50_000 - i * 100,
                4.6,
                "2018-06-01T00:00:00Z",
            ));
        }
        let pop = popularity_score(&apps, "pantry tracker").unwrap();
        assert!((5..=100).contains(&pop));
        assert!(pop >= 40);

        // Long-tail specificity should lower score vs short keyword
        let pop_long = popularity_score(&apps, "best pantry tracker for home cooks").unwrap();
        assert!(pop_long < pop);
    }

    #[test]
    fn weak_leader_override() {
        let apps = vec![
            app("Meal Plan Lite", "Small Co", 50, 4.2, "2023-01-01T00:00:00Z"),
            app("Cooking Notes", "Other Co", 30, 4.0, "2022-01-01T00:00:00Z"),
            app("Recipe Box", "Third Co", 20, 3.9, "2021-01-01T00:00:00Z"),
            app("Food Log", "Fourth Co", 10, 4.1, "2020-01-01T00:00:00Z"),
            app("Kitchen Pad", "Fifth Co", 5, 4.0, "2019-01-01T00:00:00Z"),
        ];
        let (d, b) = difficulty_score(&apps, "xyzzy mealplanzz");
        assert!(d < 50);
        let o = b["override"].as_str().unwrap_or("");
        assert!(
            o == "weak_leader" || o == "backfill_discount",
            "expected weak_leader or backfill_discount, got {o:?}"
        );
    }
}
