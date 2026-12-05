// SPDX-License-Identifier: GPL-3.0-or-later
//! Keeps a port's own shader preload from taking the whole PC (1.0.12).
//!
//! On 2026-12-05 a warm-up started from Bench 1.0.11 froze a 24-thread PC for minutes: Arbor's
//! `preload` translated on every thread, then made pipelines in 23 processes (its default: the
//! logical processors less one), each running the graphics driver's own compiler threads, all at
//! normal priority. Two limits, both applied by the runner:
//!
//! - **jobs:** the port's preload jobs switch (`[launch] preload_jobs_env`, e.g. VIctory's
//!   `VICTORY_PRELOAD_JOBS`: threads for its translation, processes for its pipelines) is set to
//!   half the logical processors (at least [`MIN_JOBS`]). The Advanced setting "Preload jobs"
//!   (`[prewarm] preload_jobs`, `--preload-jobs`) overrides it; a value the user already has in
//!   the environment is kept (the profile's scrub would otherwise drop it).
//! - **priority:** the port and the pre-launch commands start at below-normal priority (their
//!   children inherit it), and the port goes back to normal when the measured pass begins, so the
//!   measurement is not changed ([`PRIORITY_NOTE`]).

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::layers::Profile;

/// Never fewer preload jobs than this (a two-thread PC still preloads on two).
pub const MIN_JOBS: u32 = 2;

/// The plan line for the priority rule.
pub const PRIORITY_NOTE: &str =
    "priority: the port starts below normal (its preload and the warm-up can't starve the PC), back to normal when the measured pass begins";

/// Half the logical processors, at least [`MIN_JOBS`].
pub fn auto_jobs(logical: u32) -> u32 {
    (logical / 2).max(MIN_JOBS)
}

/// Where the cap's value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    /// Half the logical processors.
    Auto,
    /// The Advanced setting "Preload jobs".
    Setting,
    /// The user's own variable in Bench's environment, passed on.
    UserEnv,
}

/// The cap for one launch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cap {
    /// The port's switch (None: the port has none; only the priority limits its preload).
    pub env: Option<String>,
    pub jobs: u32,
    pub source: Source,
    pub logical: u32,
}

/// The profile's preload jobs switch (`[launch] preload_jobs_env`; "" or absent: none).
pub fn jobs_env(p: &Profile) -> Option<String> {
    p.data.pointer("/launch/preload_jobs_env").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// The cap for this profile: the Advanced setting (`setting` > 0), else the user's own value of
/// the switch in Bench's environment (`getenv`), else [`auto_jobs`].
pub fn plan(p: &Profile, setting: u32, logical: u32, getenv: &dyn Fn(&str) -> Option<String>) -> Cap {
    let env = jobs_env(p);
    let user = env.as_deref().and_then(getenv).and_then(|v| v.trim().parse::<u32>().ok()).filter(|n| *n > 0);
    let (jobs, source) = if setting > 0 {
        (setting, Source::Setting)
    } else if let Some(n) = user {
        (n, Source::UserEnv)
    } else {
        (auto_jobs(logical), Source::Auto)
    };
    Cap { env, jobs, source, logical }
}

impl Cap {
    /// Sets the switch in the launch's variables (set after the scrub, so it always reaches the port).
    pub fn apply(&self, env: &mut IndexMap<String, String>) {
        if let Some(k) = &self.env {
            env.insert(k.clone(), self.jobs.to_string());
        }
    }

    /// The jobs the port's preload is expected to run with (None: no switch, the port's own default).
    pub fn jobs_applied(&self) -> Option<u32> {
        self.env.as_ref().map(|_| self.jobs)
    }

    /// The plan line.
    pub fn line(&self) -> String {
        match &self.env {
            Some(k) => format!("preload jobs: {k}={} ({})", self.jobs, match self.source {
                Source::Auto => format!("half of {} logical processors; Advanced settings > Preload jobs changes it", self.logical),
                Source::Setting => "Advanced settings > Preload jobs".to_string(),
                Source::UserEnv => format!("your own {k}, kept"),
            }),
            None => "preload jobs: this port has no switch for it; its preload runs below normal priority only".to_string(),
        }
    }

    /// The hard processor limit (1.0.13) on the Job of the pre-launch commands and of the port until
    /// its game window opens: `jobs` of the `logical` processors' time, in hundredths of a percent
    /// (Windows' `CpuRate`). It covers every child process (the driver's compile processes, a
    /// port's `warm`/`preload` children), with or without a jobs switch. None: no limit (jobs at
    /// least the logical processors).
    pub fn cpu_rate(&self) -> Option<u32> {
        let logical = self.logical.max(1);
        (self.jobs < logical).then(|| ((u64::from(self.jobs.max(1)) * 10_000 / u64::from(logical)) as u32).clamp(100, 10_000))
    }

    /// The plan line for the processor limit.
    pub fn cpu_line(&self) -> String {
        match self.cpu_rate() {
            Some(r) => format!("processor limit: the pre-launch commands and the port until its game window opens (its own preload and every child \
                                process) get at most {} % of the processors ({} of {} logical, the preload jobs setting); lifted when the window \
                                opens: the warm-up route and the measured pass run without it", r / 100, self.jobs, self.logical),
            None => format!("processor limit: none ({} preload jobs for {} logical processors)", self.jobs, self.logical),
        }
    }

    /// The run.json record.
    pub fn record(&self) -> serde_json::Value {
        serde_json::json!({"env": self.env, "jobs": self.jobs_applied(), "source": self.source, "logical_processors": self.logical,
                           "priority": "below-normal until the measured pass",
                           "cpu_rate": self.cpu_rate(), "cpu_limit": "the Job's hard cap until the game window opens"})
    }
}

/// The logical processors of this PC.
pub fn logical_processors() -> u32 {
    std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(4)
}

/// How much longer (or shorter) a pipeline step made with `then` jobs takes with `now` jobs.
/// `then` None: an earlier preload with the port's own default (the logical processors less one,
/// VIctory's `warm.rs`), as every preload before 1.0.12 was.
pub fn pipeline_scale(then: Option<u32>, now: u32, logical: u32) -> f64 {
    let then = then.unwrap_or_else(|| logical.saturating_sub(1).max(1)).max(1);
    then as f64 / now.max(1) as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn prof(env: Option<&str>) -> Profile {
        let mut launch = json!({});
        if let Some(e) = env {
            launch["preload_jobs_env"] = json!(e);
        }
        Profile { id: "t".into(), version: "1".into(), status: "supported".into(), title: "t".into(), data: json!({"launch": launch}), file: "t.toml".into() }
    }

    #[test]
    fn half_the_threads_at_least_two() {
        assert_eq!(auto_jobs(24), 12);
        assert_eq!(auto_jobs(16), 8);
        assert_eq!(auto_jobs(3), 2);
        assert_eq!(auto_jobs(1), 2);
    }

    #[test]
    fn the_setting_wins_then_the_users_own_value_then_auto() {
        let p = prof(Some("VICTORY_PRELOAD_JOBS"));
        let none = |_: &str| None;
        let user = |k: &str| (k == "VICTORY_PRELOAD_JOBS").then(|| "6".to_string());
        assert_eq!(plan(&p, 0, 24, &none), Cap { env: Some("VICTORY_PRELOAD_JOBS".into()), jobs: 12, source: Source::Auto, logical: 24 });
        assert_eq!(plan(&p, 0, 24, &user).jobs, 6);
        assert_eq!(plan(&p, 0, 24, &user).source, Source::UserEnv);
        assert_eq!(plan(&p, 4, 24, &user).jobs, 4);
        assert_eq!(plan(&p, 4, 24, &user).source, Source::Setting);
        // a value that is not a positive number is not the user's choice
        let bad = |_: &str| Some("all".to_string());
        assert_eq!(plan(&p, 0, 24, &bad).source, Source::Auto);
    }

    #[test]
    fn the_switch_is_set_after_the_scrub() {
        let p = prof(Some("VICTORY_PRELOAD_JOBS"));
        let mut env = IndexMap::new();
        let cap = plan(&p, 0, 24, &|_| None);
        cap.apply(&mut env);
        assert_eq!(env.get("VICTORY_PRELOAD_JOBS").map(String::as_str), Some("12"));
        // the scrub drops the user's VICTORY_* but every launch variable is set again on top
        let full = crate::layers::scrubbed_env(vec![("VICTORY_PRELOAD_JOBS".to_string(), "23".to_string())], &["VICTORY_".to_string()], &env).unwrap();
        assert_eq!(full, vec![("VICTORY_PRELOAD_JOBS".to_string(), "12".to_string())]);
        assert!(cap.line().contains("VICTORY_PRELOAD_JOBS=12") && cap.line().contains("half of 24"), "{}", cap.line());
    }

    #[test]
    fn a_port_without_a_switch_gets_nothing_set() {
        let p = prof(None);
        let cap = plan(&p, 8, 24, &|_| Some("3".into()));
        let mut env = IndexMap::new();
        cap.apply(&mut env);
        assert!(env.is_empty() && cap.jobs_applied().is_none());
        assert!(cap.line().contains("no switch"));
        assert_eq!(jobs_env(&prof(Some(""))), None);
    }

    #[test]
    fn the_processor_limit_follows_the_jobs() {
        // half of 24: 50 % of the PC (CpuRate 5000), for every port, switch or not
        for env in [Some("VICTORY_PRELOAD_JOBS"), None] {
            let cap = plan(&prof(env), 0, 24, &|_| None);
            assert_eq!(cap.cpu_rate(), Some(5000));
            assert!(cap.cpu_line().contains("at most 50 %") && cap.cpu_line().contains("lifted when the window"), "{}", cap.cpu_line());
            assert_eq!(cap.record()["cpu_rate"], 5000);
        }
        // the Advanced setting moves it; as many jobs as processors: no limit
        assert_eq!(plan(&prof(None), 6, 24, &|_| None).cpu_rate(), Some(2500));
        assert_eq!(plan(&prof(None), 24, 24, &|_| None).cpu_rate(), None);
        assert_eq!(plan(&prof(None), 1, 200, &|_| None).cpu_rate(), Some(100), "at least 1 %");
        // a two-thread PC: MIN_JOBS 2 of 2, no limit
        assert_eq!(plan(&prof(None), 0, 2, &|_| None).cpu_rate(), None);
    }

    #[test]
    fn the_pipeline_step_scales_with_the_jobs() {
        // the 2026-12-05 preload: 23 processes on 24 threads; capped to 12 it takes about 23/12 as long
        assert!((pipeline_scale(None, 12, 24) - 23.0 / 12.0).abs() < 1e-9);
        assert!((pipeline_scale(Some(12), 12, 24) - 1.0).abs() < 1e-9);
        assert!((pipeline_scale(Some(16), 8, 24) - 2.0).abs() < 1e-9);
    }
}
