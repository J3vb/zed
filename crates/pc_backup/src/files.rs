//! A folder with backups: one file per day that lists what there was, and every
//! version of a note, chat or project once.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read as _, Seek as _, SeekFrom, Write as _},
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use util::ResultExt as _;

pub const KEEP_SECONDS: i64 = 30 * 24 * 60 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Kind {
    Note,
    Chat,
    Project,
    /// The list that links repositories to notes.
    NotesProjects,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub kind: Kind,
    pub name: String,
    /// The project that a chat belongs to.
    pub project: Option<String>,
    /// Says whether it changed since the last backup, without reading all of it.
    pub version: String,
    /// The name of the file with its content, which is the hash of that content.
    pub file: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Day {
    pub made_at: i64,
    pub entries: Vec<Entry>,
}

/// One version of something, at the last time that it was in a backup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub entry: Entry,
    pub made_at: i64,
    /// The first backup without it, when it is not in the newest one anymore.
    pub gone_at: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct BackupFolder {
    root: PathBuf,
}

fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn is_file_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// `2026-12-30`
pub fn is_day_name(name: &str) -> bool {
    name.len() == 10
        && name.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

impl BackupFolder {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn create(&self) -> Result<()> {
        for folder in ["days", "items"] {
            let folder = self.root.join(folder);
            fs::create_dir_all(&folder)
                .with_context(|| format!("creating {}", folder.display()))?;
        }
        Ok(())
    }

    /// Whether [`Self::create`] was done and the folder can be reached now.
    pub fn is_there(&self) -> bool {
        self.root.join("days").is_dir()
    }

    /// Fails when nothing can be written here.
    pub fn try_writing(&self) -> Result<()> {
        let path = self.root.join("days").join(".zed-test");
        fs::write(&path, b"test")?;
        fs::remove_file(&path)?;
        Ok(())
    }

    fn item_path(&self, name: &str) -> Result<PathBuf> {
        ensure!(is_file_name(name), "a backup file with a strange name");
        let folder = name.get(..2).context("a backup file without a name")?;
        Ok(self.root.join("items").join(folder).join(name))
    }

    fn day_path(&self, name: &str) -> Result<PathBuf> {
        ensure!(is_day_name(name), "a backup day with a strange name");
        Ok(self.root.join("days").join(format!("{name}.json")))
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        let folder = path.parent().context("a file without a folder")?;
        fs::create_dir_all(folder)?;
        // Another name first, so half a file never looks like a whole one.
        let new = path.with_extension("new");
        let mut file = fs::File::create(&new)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&new, path).with_context(|| format!("writing {}", path.display()))
    }

    /// The names of the days, oldest first.
    pub fn days(&self) -> Result<Vec<String>> {
        let folder = self.root.join("days");
        let mut names = Vec::new();
        for entry in
            fs::read_dir(&folder).with_context(|| format!("reading {}", folder.display()))?
        {
            let name = entry?.file_name();
            if let Some(name) = name.to_str().and_then(|name| name.strip_suffix(".json"))
                && is_day_name(name)
            {
                names.push(name.to_string());
            }
        }
        names.sort();
        Ok(names)
    }

    pub fn day_bytes(&self, name: &str) -> Result<Vec<u8>> {
        let path = self.day_path(name)?;
        fs::read(&path).with_context(|| format!("reading {}", path.display()))
    }

    pub fn day(&self, name: &str) -> Result<Day> {
        read_day(&self.day_bytes(name)?)
    }

    /// Every file of a day must be there before the day itself.
    pub fn add_day(&self, name: &str, bytes: &[u8]) -> Result<()> {
        for entry in read_day(bytes)?.entries {
            ensure!(self.has_item(&entry.file), "this backup is not complete");
        }
        self.write(&self.day_path(name)?, bytes)
    }

    pub fn has_item(&self, name: &str) -> bool {
        self.item_path(name).is_ok_and(|path| path.is_file())
    }

    pub fn item(&self, name: &str) -> Result<Vec<u8>> {
        let path = self.item_path(name)?;
        let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        ensure!(hash(&bytes) == name, "this backup is damaged");
        Ok(bytes)
    }

    /// A part of a file, to send it. Less than `length` when it is the last part.
    pub fn item_part(&self, name: &str, offset: u64, length: u64) -> Result<Vec<u8>> {
        let mut file = fs::File::open(self.item_path(name)?)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        file.take(length).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    pub fn add_item(&self, bytes: &[u8]) -> Result<String> {
        let name = hash(bytes);
        if !self.has_item(&name) {
            self.write(&self.item_path(&name)?, bytes)?;
        }
        Ok(name)
    }

    /// Like [`Self::add_item`], for a file that should have this name.
    pub fn add_named_item(&self, name: &str, bytes: &[u8]) -> Result<()> {
        ensure!(hash(bytes) == name, "this backup did not arrive well");
        self.add_item(bytes)?;
        Ok(())
    }

    /// Adds a day from another folder. Two laptops can each have made a backup on
    /// the same day, for example when one replaces the other. What only the other
    /// one has is then added to the day that is here. Returns the time of the day.
    pub fn merge_day(&self, name: &str, bytes: &[u8]) -> Result<i64> {
        let other = read_day(bytes)?;
        let is_known = self.day_path(name)?.is_file();
        let here = is_known.then(|| self.day(name).log_err()).flatten();
        let Some(mut here) = here else {
            self.add_day(name, bytes)?;
            return Ok(other.made_at);
        };
        let known: BTreeSet<_> = here
            .entries
            .iter()
            .map(|entry| (&entry.id, &entry.file))
            .collect();
        let mut entries: Vec<_> = other
            .entries
            .into_iter()
            .filter(|entry| !known.contains(&(&entry.id, &entry.file)))
            .collect();
        if entries.is_empty() && other.made_at <= here.made_at {
            return Ok(here.made_at);
        }
        // Last, because the next backup goes on with the last entry of an id.
        entries.append(&mut here.entries);
        let day = Day {
            made_at: here.made_at.max(other.made_at),
            entries,
        };
        self.add_day(name, &serde_json::to_vec(&day)?)?;
        Ok(day.made_at)
    }

    /// Copies what `other` has and this folder does not.
    pub fn add_days_of(&self, other: &Self, now: i64) -> Result<()> {
        let known: BTreeSet<_> = self.days()?.into_iter().collect();
        let mut problem = None;
        let days = other.days()?;
        let newest = days.last().cloned();
        for name in days {
            let is_known = known.contains(&name);
            let result = (|| {
                let bytes = other.day_bytes(&name)?;
                if is_known && self.day_bytes(&name).is_ok_and(|here| here == bytes) {
                    return Ok(());
                }
                let day = read_day(&bytes)?;
                if day.made_at < now - KEEP_SECONDS && Some(&name) != newest.as_ref() {
                    return Ok(());
                }
                for entry in &day.entries {
                    if !self.has_item(&entry.file) {
                        self.add_named_item(&entry.file, &other.item(&entry.file)?)?;
                    }
                }
                self.merge_day(&name, &bytes).map(|_| ())
            })();
            // One damaged day must not stop the other days.
            match result {
                Err(error) if is_known => {
                    log::error!("backups: can not compare {name}: {error:#}");
                }
                Err(error) => problem = Some(error),
                Ok(()) => {}
            }
        }
        problem.map_or(Ok(()), Err)
    }

    /// Removes days that are too old, but never the newest one.
    pub fn clean_up(&self, now: i64) -> Result<()> {
        let mut names = self.days()?;
        let Some(newest) = names.pop() else {
            return Ok(());
        };
        let mut used: BTreeSet<String> = BTreeSet::new();
        // An unreadable day stops this, because its files would look unused.
        used.extend(
            self.day(&newest)?
                .entries
                .into_iter()
                .map(|entry| entry.file),
        );
        for name in names {
            let day = self.day(&name)?;
            if day.made_at < now - KEEP_SECONDS {
                fs::remove_file(self.day_path(&name)?)?;
            } else {
                used.extend(day.entries.into_iter().map(|entry| entry.file));
            }
        }
        for folder in fs::read_dir(self.root.join("items"))? {
            let folder = folder?;
            if !folder.file_type()?.is_dir() {
                continue;
            }
            for file in fs::read_dir(folder.path())? {
                let file = file?;
                let name = file.file_name();
                if let Some(name) = name.to_str()
                    && is_file_name(name)
                    && !used.contains(name)
                {
                    fs::remove_file(file.path())?;
                }
            }
        }
        Ok(())
    }

    /// The newest day that can be read, with its name.
    pub fn newest_day(&self) -> Result<Option<(String, Day)>> {
        for name in self.days()?.into_iter().rev() {
            match self.day(&name) {
                Ok(day) => return Ok(Some((name, day))),
                Err(error) => log::error!("backups: can not read {name}: {error:#}"),
            }
        }
        Ok(None)
    }

    /// Everything that can be restored, newest first.
    pub fn versions(&self) -> Result<Vec<Version>> {
        let mut versions: BTreeMap<(String, String), Version> = BTreeMap::new();
        let mut present: BTreeSet<String> = BTreeSet::new();
        let mut gone_at: BTreeMap<String, i64> = BTreeMap::new();
        for name in self.days()? {
            let day = match self.day(&name) {
                Ok(day) => day,
                Err(error) => {
                    log::error!("backups: can not read {name}: {error:#}");
                    continue;
                }
            };
            let now_present: BTreeSet<String> =
                day.entries.iter().map(|entry| entry.id.clone()).collect();
            for id in present.difference(&now_present) {
                gone_at.insert(id.clone(), day.made_at);
            }
            for id in &now_present {
                gone_at.remove(id);
            }
            present = now_present;
            for entry in day.entries {
                versions.insert(
                    (entry.id.clone(), entry.version.clone()),
                    Version {
                        entry,
                        made_at: day.made_at,
                        gone_at: None,
                    },
                );
            }
        }
        let mut versions: Vec<_> = versions.into_values().collect();
        for version in &mut versions {
            version.gone_at = gone_at.get(&version.entry.id).copied();
        }
        versions.sort_by(|left, right| {
            (
                right.made_at,
                left.entry.kind,
                left.entry.name.to_lowercase(),
            )
                .cmp(&(
                    left.made_at,
                    right.entry.kind,
                    right.entry.name.to_lowercase(),
                ))
        });
        Ok(versions)
    }
}

pub fn read_day(bytes: &[u8]) -> Result<Day> {
    serde_json::from_slice(bytes).context("this backup is damaged")
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 24 * 60 * 60;

    fn folder() -> (tempfile::TempDir, BackupFolder) {
        let directory = tempfile::tempdir().expect("a folder");
        let folder = BackupFolder::new(directory.path().join("backups"));
        folder.create().expect("creating");
        (directory, folder)
    }

    fn add(folder: &BackupFolder, name: &str, made_at: i64, notes: &[(&str, &str)]) {
        let entries = notes
            .iter()
            .map(|(id, text)| Entry {
                id: id.to_string(),
                kind: Kind::Note,
                name: id.to_uppercase(),
                project: None,
                version: text.to_string(),
                file: folder.add_item(text.as_bytes()).expect("adding"),
            })
            .collect();
        let day = serde_json::to_vec(&Day { made_at, entries }).expect("a day");
        folder.add_day(name, &day).expect("adding a day");
    }

    fn shown(folder: &BackupFolder) -> Vec<(String, String, i64, Option<i64>)> {
        folder
            .versions()
            .expect("versions")
            .into_iter()
            .map(|version| {
                (
                    version.entry.id,
                    version.entry.version,
                    version.made_at / DAY,
                    version.gone_at.map(|time| time / DAY),
                )
            })
            .collect()
    }

    #[test]
    fn every_version_is_listed_once_with_its_last_day() {
        let (_directory, folder) = folder();
        add(&folder, "2026-12-01", DAY, &[("a", "one"), ("b", "gone")]);
        add(&folder, "2026-12-02", 2 * DAY, &[("a", "one")]);
        add(&folder, "2026-12-03", 3 * DAY, &[("a", "two")]);
        assert_eq!(
            shown(&folder),
            [
                ("a".into(), "two".into(), 3, None),
                ("a".into(), "one".into(), 2, None),
                ("b".into(), "gone".into(), 1, Some(2)),
            ]
        );
    }

    #[test]
    fn old_days_go_with_the_files_that_only_they_used() {
        let (_directory, folder) = folder();
        add(&folder, "2026-11-01", DAY, &[("a", "old"), ("b", "same")]);
        add(&folder, "2026-12-01", 31 * DAY, &[("b", "same")]);
        add(&folder, "2026-12-02", 32 * DAY, &[("b", "same")]);
        folder.clean_up(32 * DAY).expect("cleaning up");
        assert_eq!(folder.days().expect("days"), ["2026-12-01", "2026-12-02"]);
        assert!(!folder.has_item(&hash(b"old")));
        assert!(folder.has_item(&hash(b"same")));

        // After a long time without a PC, the last backup is still there.
        folder.clean_up(500 * DAY).expect("cleaning up");
        assert_eq!(folder.days().expect("days"), ["2026-12-02"]);
        assert!(folder.has_item(&hash(b"same")));
    }

    #[test]
    fn a_damaged_day_never_makes_files_look_unused() {
        let (_directory, folder) = folder();
        add(&folder, "2026-12-01", DAY, &[("a", "one")]);
        add(&folder, "2026-12-02", 2 * DAY, &[("b", "two")]);
        fs::write(folder.day_path("2026-12-01").expect("path"), "{").expect("damaging");
        assert!(folder.clean_up(3 * DAY).is_err());
        assert!(folder.has_item(&hash(b"one")));
        assert_eq!(shown(&folder), [("b".into(), "two".into(), 2, None)]);
    }

    #[test]
    fn copying_goes_on_after_a_damaged_file() {
        let (_directory, from) = folder();
        let (_other_directory, to) = folder();
        add(&from, "2026-12-01", DAY, &[("a", "one"), ("b", "same")]);
        add(&from, "2026-12-02", 2 * DAY, &[("b", "same")]);
        let damaged = from.item_path(&hash(b"one")).expect("path");
        fs::write(&damaged, "something else").expect("damaging");
        assert!(to.add_days_of(&from, 3 * DAY).is_err());
        assert_eq!(to.days().expect("days"), ["2026-12-02"]);
        assert_eq!(to.item(&hash(b"same")).expect("item"), b"same");

        fs::write(&damaged, "one").expect("repairing");
        to.add_days_of(&from, 3 * DAY).expect("copying");
        assert_eq!(shown(&to), shown(&from));
    }

    #[test]
    fn two_laptops_with_a_backup_on_the_same_day_lose_nothing() {
        let (_directory, new) = folder();
        let (_other_directory, nas) = folder();
        add(
            &nas,
            "2026-12-01",
            DAY,
            &[("a", "old"), ("b", "only there")],
        );
        add(&new, "2026-12-01", DAY + 5, &[("a", "new")]);
        new.add_days_of(&nas, DAY).expect("getting them back");
        nas.add_days_of(&new, DAY).expect("copying");
        let texts = |folder: &BackupFolder| {
            let mut texts: Vec<_> = shown(folder).into_iter().map(|shown| shown.1).collect();
            texts.sort();
            texts
        };
        assert_eq!(texts(&new), ["new", "old", "only there"]);
        assert_eq!(texts(&nas), texts(&new));
        let newest = new.newest_day().expect("reading").expect("a day").1;
        assert_eq!(newest.made_at, DAY + 5);
        let last = newest.entries.iter().rfind(|entry| entry.id == "a");
        assert_eq!(last.map(|entry| entry.version.as_str()), Some("new"));

        let before = new.day_bytes("2026-12-01").expect("reading");
        new.add_days_of(&nas, DAY).expect("again");
        assert_eq!(new.day_bytes("2026-12-01").expect("reading"), before);
    }

    #[test]
    fn names_from_elsewhere_stay_inside_the_folder() {
        let (_directory, folder) = folder();
        assert!(folder.day_bytes("../../x.y").is_err());
        assert!(folder.item("../secret").is_err());
        assert!(folder.add_named_item(&hash(b"a"), b"b").is_err());
        let item = folder.add_item(b"0123456789").expect("adding");
        assert_eq!(folder.item_part(&item, 4, 4).expect("part"), b"4567");
        assert_eq!(folder.item_part(&item, 8, 4).expect("part"), b"89");
    }
}
