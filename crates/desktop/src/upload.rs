// ABOUTME: Where a warehouse is uploaded: a folder of an S3 or R2 bucket, through `fhir-pipes refresh --push`.
// ABOUTME: The secret key is given to rclone in its environment, and what a dry run printed is counted here.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::omop::find_program;

/// The name of the rclone remote. `rclone_env` defines it, so the person's
/// own rclone settings are not read or changed.
const REMOTE: &str = "fhirpipes";

pub const NO_RCLONE: &str = "The upload needs the program rclone, which comes with the app and is \
     missing. Install the app again, or turn the upload off.";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Service {
    #[default]
    R2,
    S3,
    Other,
}

impl Service {
    pub const ALL: [Service; 3] = [Service::R2, Service::S3, Service::Other];

    pub fn title(self) -> &'static str {
        match self {
            Service::R2 => "Cloudflare R2",
            Service::S3 => "Amazon S3",
            Service::Other => "Other S3-compatible service",
        }
    }

    /// What `Upload::place` is for it.
    pub fn place(self) -> &'static str {
        match self {
            Service::R2 => "Account ID or S3 API address",
            Service::S3 => "Region",
            Service::Other => "Address",
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum What {
    #[default]
    Everything,
    /// The Location tables and the map tiles.
    Locations,
    /// Every other table.
    Tables,
}

impl What {
    pub const ALL: [What; 3] = [What::Everything, What::Locations, What::Tables];

    pub fn title(self) -> &'static str {
        match self {
            What::Everything => "Everything: tables, Location files and map tiles",
            What::Locations => "Only Location files and map tiles",
            What::Tables => "Only the other tables",
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upload {
    pub service: Service,
    /// The region of Amazon S3, or the address of another service.
    pub place: String,
    pub bucket: String,
    /// The folder in the bucket; empty for its root.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub key_id: String,
    pub what: What,
    /// The first upload was made, after its preview. From then on each
    /// refresh ends with one.
    #[serde(default)]
    pub started: bool,
}

/// `[push]` of a refresh config.
#[derive(Serialize)]
pub struct PushSection<'a> {
    remote: &'a str,
    bucket: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    path: &'a str,
    dirs: &'static [&'static str],
    files: &'static [&'static str],
    exclude: Vec<&'a str>,
    catalog: bool,
    uploaded_list: String,
}

impl Upload {
    /// The upload with its fields tidied, or what is wrong with it.
    pub fn checked(mut self) -> Result<Upload, String> {
        for field in [
            &mut self.place,
            &mut self.bucket,
            &mut self.path,
            &mut self.key_id,
        ] {
            *field = field.trim().to_string();
        }
        self.path = self.path.trim_matches('/').to_string();
        self.place = match self.service {
            Service::S3 if self.place.is_empty() => {
                return Err("Enter the bucket's region, such as eu-west-1.".into());
            }
            Service::S3 => self.place,
            Service::R2 if is_account_id(&self.place) => {
                format!("https://{}.r2.cloudflarestorage.com", self.place)
            }
            Service::R2 | Service::Other => origin(&self.place)?,
        };
        if self.bucket.is_empty() || self.bucket.contains(['/', ':', ' ']) {
            return Err("Enter the name of the bucket, without a folder.".into());
        }
        if !self.path.is_empty() && self.path.split('/').any(|p| matches!(p, "" | "." | "..")) {
            return Err("The folder in the bucket must be like clinic or clinics/a.".into());
        }
        if self.key_id.is_empty() {
            return Err("Enter the access key ID of the bucket.".into());
        }
        Ok(self)
    }

    /// Whether a preview of one still holds for the other.
    pub fn same_target(&self, other: &Upload) -> bool {
        self.same_folder(other) && self.what == other.what
    }

    /// Whether both write to the same folder of the same bucket.
    pub fn same_folder(&self, other: &Upload) -> bool {
        (&self.place, &self.bucket, &self.path) == (&other.place, &other.bucket, &other.path)
    }

    /// The bucket and the folder, for a person.
    pub fn target(&self) -> String {
        match self.path.as_str() {
            "" => self.bucket.clone(),
            path => format!("{}/{path}", self.bucket),
        }
    }

    /// `locations` says whether the Location files are made: without them, a
    /// view's table can have their name. `others` are more patterns to exclude.
    pub fn section<'a>(&'a self, locations: bool, others: &'a [String]) -> PushSection<'a> {
        // Portolan, a catalog of Location files, keeps its own files between
        // them in the bucket. What is excluded is not deleted there.
        let mut exclude = vec![".DS_Store", ".portolan/**"];
        exclude.extend(match self.what {
            What::Everything => [
                "/locations/**.json",
                "/locations/**.md",
                "/locations/items.parquet",
                "/locations/styles/**",
            ]
            .as_slice(),
            What::Locations => &["*.json", "*.md", "/items.parquet", "/styles/**"],
            What::Tables if locations => &["/locations/**", "/location_hierarchy/**"],
            What::Tables => &[],
        });
        for other in others {
            if !exclude.contains(&other.as_str()) {
                exclude.push(other);
            }
        }
        let (dirs, files): (&[_], &[_]) = match self.what {
            What::Everything => (&["parquet", "tiles", "views"], &["manifest.json"]),
            What::Locations => (
                &["parquet/locations", "parquet/location_hierarchy", "tiles"],
                &[],
            ),
            What::Tables => (&["parquet", "views"], &["manifest.json"]),
        };
        PushSection {
            remote: REMOTE,
            bucket: &self.bucket,
            path: &self.path,
            dirs,
            files,
            exclude,
            // They name every table.
            catalog: self.what != What::Locations,
            uploaded_list: self.list(),
        }
    }

    /// The file in the warehouse that lists what was uploaded. Each folder of
    /// a bucket has its own: what is in one says nothing about another.
    fn list(&self) -> String {
        let mut crc = flate2::Crc::new();
        for part in [&self.place, &self.bucket, &self.path] {
            crc.update(part.as_bytes());
            crc.update(b"\n");
        }
        format!("uploaded-{:08x}.json", crc.sum())
    }

    /// The variables that define the rclone remote, with an empty secret
    /// when only their names are wanted.
    pub fn rclone_env(&self, secret: &str) -> Vec<(&'static str, String)> {
        let (provider, region, endpoint) = match self.service {
            Service::R2 => ("Cloudflare", "auto", self.place.as_str()),
            Service::S3 => ("AWS", self.place.as_str(), ""),
            Service::Other => ("Other", "", self.place.as_str()),
        };
        [
            // No settings file: one with a password would be asked for.
            ("RCLONE_CONFIG", ""),
            ("RCLONE_CONFIG_FHIRPIPES_TYPE", "s3"),
            ("RCLONE_CONFIG_FHIRPIPES_PROVIDER", provider),
            ("RCLONE_CONFIG_FHIRPIPES_REGION", region),
            ("RCLONE_CONFIG_FHIRPIPES_ENDPOINT", endpoint),
            ("RCLONE_CONFIG_FHIRPIPES_ACCESS_KEY_ID", &self.key_id),
            ("RCLONE_CONFIG_FHIRPIPES_SECRET_ACCESS_KEY", secret),
            // A key for one bucket may not look for others or make one.
            ("RCLONE_CONFIG_FHIRPIPES_NO_CHECK_BUCKET", "true"),
        ]
        .map(|(name, value)| (name, value.to_string()))
        .into()
    }

    /// `rclone_env`, with a PATH that has rclone.
    pub fn env(&self, secret: &str) -> Result<Vec<(&'static str, String)>, String> {
        let rclone = find_program("rclone").ok_or(NO_RCLONE)?;
        let mut env = self.rclone_env(secret);
        env.push(("PATH", path_with(rclone.parent())));
        Ok(env)
    }
}

/// The PATH with `folder` first: one opened from the Finder has a short one.
fn path_with(folder: Option<&Path>) -> String {
    let path = std::env::var("PATH").unwrap_or_default();
    match folder {
        Some(folder) => format!("{}:{path}", folder.display()),
        None => path,
    }
}

fn is_account_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The address without what follows the host: Cloudflare shows one that ends
/// with the bucket.
fn origin(address: &str) -> Result<String, String> {
    let split = address
        .split_once("://")
        .filter(|(scheme, _)| matches!(*scheme, "https" | "http"));
    let Some((scheme, rest)) = split else {
        return Err("The address of the service must start with https://.".into());
    };
    let host = rest.split('/').next().unwrap_or_default();
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    if host.is_empty() || host.contains(['@', ' ', '?', '#']) {
        return Err("Enter the address of the service, such as https://s3.example.org.".into());
    }
    if scheme == "http" && !matches!(name, "localhost" | "127.0.0.1") {
        return Err("The address must start with https://, so that the data is encrypted.".into());
    }
    Ok(format!("{scheme}://{host}"))
}

/// What an upload said it did, or a dry run that it would do.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Preview {
    pub copied: usize,
    /// The files in the bucket that would be deleted.
    pub deleted: Vec<String>,
    /// The tables in the bucket that this warehouse did not upload.
    pub left: Vec<String>,
    /// The tables of this warehouse with files there that it did not upload.
    /// With any, nothing is uploaded.
    pub mixed: Vec<String>,
}

impl Preview {
    /// Counts the lines that rclone writes with `--dry-run`, such as
    /// `2026/01/01 00:00:00 NOTICE: a/b.parquet: Skipped copy as --dry-run is
    /// set (size 1Ki)`, and the lines of fhir-pipes about what it leaves.
    pub fn of<'a>(lines: impl IntoIterator<Item = &'a str>) -> Preview {
        let mut preview = Preview::default();
        for line in lines {
            if let Some(line) = line.strip_prefix("   left ") {
                if let Some((table, about)) = line.split_once(" in the bucket: ") {
                    match about.ends_with("files of this warehouse too") {
                        true => preview.mixed.push(table.to_string()),
                        false => preview.left.push(table.to_string()),
                    }
                }
                continue;
            }
            let Some((_, line)) = line.split_once(" NOTICE: ") else {
                continue;
            };
            if line.contains(": Skipped copy as --dry-run is set") {
                preview.copied += 1;
            } else if let Some((file, _)) = line.split_once(": Skipped delete as --dry-run is set")
            {
                preview.deleted.push(file.to_string());
            }
        }
        preview
    }

    /// What is left in the bucket, in a sentence that follows another. Empty
    /// when it has only what this warehouse uploaded.
    pub fn about_left(&self) -> String {
        if self.left.is_empty() {
            return String::new();
        }
        let names = some(&self.left);
        format!(" Left alone, as this warehouse did not upload it: {names}.")
    }

    /// Why nothing was uploaded to `target` and what to do, when the bucket
    /// has files of others in tables of this warehouse.
    pub fn refused(&self, target: &str) -> Option<String> {
        if self.mixed.is_empty() {
            return None;
        }
        // All of them: each has to be dealt with.
        let names = self.mixed.join(", ");
        Some(format!(
            "Nothing was uploaded to {target}. It has files that this warehouse did not upload \
             in {names}. This warehouse makes the same, so its rows and theirs would be read as \
             one table. Choose another folder in the bucket, or delete those files there."
        ))
    }
}

fn some(names: &[String]) -> String {
    match names {
        [first, second, _, _, ..] => format!("{first}, {second} and {} more", names.len() - 2),
        names => names.join(", "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upload() -> Upload {
        Upload {
            place: "0123456789abcdef0123456789abcdef".into(),
            bucket: " maps ".into(),
            path: "/clinics/a/".into(),
            key_id: "id".into(),
            ..Upload::default()
        }
    }

    #[test]
    fn the_fields_are_tidied_and_checked() {
        let r2 = "https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com";
        let good = upload().checked().unwrap();
        assert_eq!(
            (good.place.as_str(), good.target()),
            (r2, "maps/clinics/a".into())
        );
        // Its own result can be saved again, and an address with the bucket.
        assert_eq!(good.clone().checked().unwrap(), good);
        let shown = Upload {
            place: format!("{r2}/maps"),
            ..upload()
        };
        assert_eq!(shown.checked().unwrap(), good);

        let other = |place: &str| Upload {
            service: Service::Other,
            place: place.into(),
            ..upload()
        };
        assert!(other("http://127.0.0.1:9000").checked().is_ok());
        for bad in [
            other("http://s3.example.org"),
            other("s3.example.org"),
            other("https://"),
            other("https://key:secret@s3.example.org"),
            Upload {
                bucket: "maps/a".into(),
                ..upload()
            },
            Upload {
                bucket: String::new(),
                ..upload()
            },
            Upload {
                path: "a/../b".into(),
                ..upload()
            },
            Upload {
                key_id: String::new(),
                ..upload()
            },
            Upload {
                service: Service::S3,
                place: String::new(),
                ..upload()
            },
        ] {
            assert!(bad.clone().checked().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn each_folder_of_a_bucket_has_its_own_list() {
        let one = upload().checked().unwrap();
        let what = Upload {
            what: What::Tables,
            ..one.clone()
        };
        assert_eq!(one.list(), what.list());
        let other = Upload {
            path: String::new(),
            ..one.clone()
        };
        assert_ne!(one.list(), other.list());
        // The lists of earlier versions are found by it.
        assert_eq!(one.list(), "uploaded-91cd1f0d.json");
    }

    #[test]
    fn what_a_settings_file_leaves_out_is_left_out_too() {
        let others = ["*.tmp".to_string(), ".DS_Store".to_string()];
        let upload = upload();
        let exclude = upload.section(true, &others).exclude;
        assert_eq!(exclude.iter().filter(|e| **e == ".DS_Store").count(), 1);
        assert!(exclude.contains(&"*.tmp") && exclude.contains(&"/locations/**.json"));
    }

    #[test]
    fn a_dry_run_is_counted() {
        let lines = [
            "== push /w → fhirpipes:maps (dry run)",
            "2026/12/24 17:26:42 NOTICE: p/part-0.parquet: Skipped copy as --dry-run is set (size 9Ki)",
            "2026/12/24 17:26:42 NOTICE: old/part-0.parquet: Skipped delete as --dry-run is set (size 3)",
            "2026/12/24 17:26:42 NOTICE:    20.306 KiB / 20.306 KiB, 100%, 0 B/s, ETA -",
            "   left parquet/grid in the bucket: 3 not uploaded from this warehouse",
            "   left parquet/patients in the bucket: 1 not uploaded from this warehouse, which has files of this warehouse too",
            "   parquet/",
        ];
        let mut preview = Preview::of(lines);
        let expected = Preview {
            copied: 1,
            deleted: vec!["old/part-0.parquet".into()],
            left: vec!["parquet/grid".into()],
            mixed: vec!["parquet/patients".into()],
        };
        assert_eq!(preview, expected);
        let about = preview.about_left();
        assert!(
            about.contains("did not upload it: parquet/grid."),
            "{about}"
        );
        let refused = preview.refused("maps/clinic").unwrap();
        assert!(refused.contains("in parquet/patients."), "{refused}");
        preview.left = ["a", "b", "c", "d"].map(String::from).into();
        assert!(preview.about_left().contains(": a, b and 2 more."));
        assert_eq!(Preview::default().about_left(), "");
        assert_eq!(Preview::default().refused("maps"), None);
    }
}
