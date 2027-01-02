use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::PidRecord;
use super::error::{IoContext, LauncherError};

const PIDS: &str = "pids.json";
const STOPPING: &str = "stopping";
const EFFECTIVE_CONFIG: &str = "effective_config.toml";

/// `runs/<run-id>/`.
#[derive(Clone, Debug)]
pub(super) struct RunDir(PathBuf);

impl RunDir {
    pub fn create(root: &Path, run_id: &str) -> Result<Self, LauncherError> {
        let dir = Self::named(root, run_id)?;
        let runs = root.join("runs");
        fs::create_dir_all(&runs).context(|| format!("create {}", runs.display()))?;
        fs::create_dir(&dir.0).map_err(|source| match source.kind() {
            std::io::ErrorKind::AlreadyExists => LauncherError::RunExists(run_id.to_string()),
            _ => LauncherError::Io {
                context: format!("create {}", dir.0.display()),
                source,
            },
        })?;
        for sub in ["logs", "metrics"] {
            let path = dir.0.join(sub);
            fs::create_dir(&path).context(|| format!("create {}", path.display()))?;
        }
        Ok(dir)
    }

    /// The given run, or the most recently started one.
    pub fn find(root: &Path, run_id: Option<&str>) -> Result<Self, LauncherError> {
        if let Some(id) = run_id {
            return Self::named(root, id);
        }
        let runs = root.join("runs");
        let started = |dir: &Path| fs::metadata(dir.join(EFFECTIVE_CONFIG))?.modified();
        fs::read_dir(&runs)
            .context(|| format!("read {}", runs.display()))?
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                Some((started(&path).ok()?, path))
            })
            .max()
            .map(|(_, path)| Self(path))
            .ok_or(LauncherError::NoRuns(runs))
    }

    /// The id becomes a path component, so it must not lead out of `runs/`.
    fn named(root: &Path, run_id: &str) -> Result<Self, LauncherError> {
        let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        if run_id.is_empty() || run_id.starts_with('.') || !run_id.chars().all(allowed) {
            return Err(LauncherError::BadRunId(run_id.to_string()));
        }
        Ok(Self(root.join("runs").join(run_id)))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn read_pids(&self) -> Result<Option<Vec<PidRecord>>, LauncherError> {
        self.read_json(PIDS)
    }

    pub fn write_pids(&self, pids: &[PidRecord]) -> Result<(), LauncherError> {
        self.write_json(PIDS, &pids)
    }

    pub fn remove_pids(&self) -> Result<(), LauncherError> {
        self.remove(PIDS)
    }

    pub fn mark_stopping(&self) -> Result<(), LauncherError> {
        let path = self.0.join(STOPPING);
        fs::write(&path, "").context(|| format!("write {}", path.display()))
    }

    pub fn is_stopping(&self) -> bool {
        self.0.join(STOPPING).exists()
    }

    pub fn read_json<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, LauncherError> {
        let path = self.0.join(name);
        let src = match fs::read(&path) {
            Ok(src) => src,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).context(|| format!("read {}", path.display())),
        };
        serde_json::from_slice(&src)
            .map(Some)
            .map_err(|source| LauncherError::Json { path, source })
    }

    /// Replaces the file in one step: other commands may be reading it.
    pub fn write_json<T: Serialize>(&self, name: &str, value: &T) -> Result<(), LauncherError> {
        let path = self.0.join(name);
        let json = serde_json::to_vec_pretty(value).map_err(|source| LauncherError::Json {
            path: path.clone(),
            source,
        })?;
        let tmp = self.0.join(format!("{name}.tmp"));
        fs::write(&tmp, json)
            .and_then(|()| fs::rename(&tmp, &path))
            .context(|| format!("write {}", path.display()))
    }

    pub fn remove(&self, name: &str) -> Result<(), LauncherError> {
        let path = self.0.join(name);
        match fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).context(|| format!("remove {}", path.display()))
            }
            _ => Ok(()),
        }
    }
}

/// `YYYYMMDD-HHMMSS-<seed>` in UTC.
pub(super) fn default_run_id(now: SystemTime, seed: u64) -> String {
    let secs = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, time) = (secs / 86_400, secs % 86_400);
    let (year, month, day) = civil_date(days);
    let (hour, minute, second) = (time / 3600, time / 60 % 60, time % 60);
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}-{seed}")
}

/// Gregorian date of a day count since 1970-01-01 (Hinnant's `civil_from_days`).
fn civil_date(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn default_run_ids_are_utc_timestamps() {
        for (secs, expected) in [
            (0, "19700101-000000-7"),
            (951_827_696, "20000229-123456-7"),
            (1_735_689_599, "20241231-235959-7"),
            (4_107_542_400, "21000301-000000-7"),
        ] {
            let now = UNIX_EPOCH + Duration::from_secs(secs);
            assert_eq!(default_run_id(now, 7), expected);
        }
    }

    #[test]
    fn run_ids_cannot_leave_the_runs_directory() {
        let root = tempfile::tempdir().unwrap();
        for bad in ["", ".", "..", "../x", "a/b", "/etc", ".hidden"] {
            let result = RunDir::create(root.path(), bad);
            assert!(matches!(result, Err(LauncherError::BadRunId(_))), "{bad:?}");
        }
        RunDir::create(root.path(), "ok-1_2.3").unwrap();
        let again = RunDir::create(root.path(), "ok-1_2.3");
        assert!(matches!(again, Err(LauncherError::RunExists(_))));
    }

    #[test]
    fn the_latest_run_is_the_one_started_last_whatever_its_name() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("runs")).unwrap();
        let none = RunDir::find(root.path(), None);
        assert!(matches!(none, Err(LauncherError::NoRuns(_))));
        for (name, age) in [("a-new", 0), ("z-old", 100)] {
            let dir = RunDir::create(root.path(), name).unwrap();
            let file = fs::File::create(dir.path().join(EFFECTIVE_CONFIG)).unwrap();
            let started = SystemTime::now() - Duration::from_secs(age);
            file.set_modified(started).unwrap();
        }
        let latest = RunDir::find(root.path(), None).unwrap();
        assert!(latest.path().ends_with("a-new"));
    }
}
