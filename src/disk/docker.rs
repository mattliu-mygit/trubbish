//! `Disk::docker` for `Direct`: what Docker holds, from `docker system df -v` (volumes, images,
//! build cache, each with its size) and `docker ps -a` (each container's state and mounts). Both
//! take a fraction of a second.

use std::process::Command;
use std::time::Duration;

use jiff::Timestamp;
use jiff::fmt::strtime;
use serde::Deserialize;

use super::command;
use super::{BuildCache, Container, Docker, Image, Volume};
use crate::Result;

/// Docker answers in well under a second; one that doesn't is stuck, such as a VM starting.
const LIMIT: Duration = Duration::from_secs(30);

/// None when `docker` isn't on PATH.
pub fn read() -> Result<Option<Docker>> {
    let mut df = Command::new("docker");
    df.args(["system", "df", "-v", "--format", "{{json .}}"]);
    let df = match command::stdout(df, LIMIT) {
        Ok(text) => text,
        Err(error) if error.starts_with("can't run docker: ") && !on_path("docker") => {
            return Ok(None);
        }
        Err(error) => return Err(format!("Docker didn't answer: {error}")),
    };
    let mut ps = Command::new("docker");
    ps.args(["ps", "--all", "--no-trunc", "--format", "{{json .}}"]);
    let ps =
        command::stdout(ps, LIMIT).map_err(|error| format!("Docker didn't answer: {error}"))?;
    parse(&df, &ps).map(Some)
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|folder| folder.join(program).is_file())
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Df {
    #[serde(default)]
    images: Vec<DfImage>,
    #[serde(default)]
    volumes: Vec<DfVolume>,
    #[serde(default)]
    build_cache: Vec<DfCache>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DfImage {
    #[serde(rename = "ID")]
    id: String,
    repository: String,
    tag: String,
    size: String,
    unique_size: String,
    created_at: String,
    containers: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DfVolume {
    name: String,
    size: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DfCache {
    size: String,
    in_use: String,
    last_used_at: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Ps {
    names: String,
    state: String,
    mounts: String,
}

fn parse(df: &str, ps: &str) -> Result<Docker> {
    let df: Df = serde_json::from_str(df.trim())
        .map_err(|error| format!("docker system df printed what Trubbish can't read: {error}"))?;
    let containers = ps
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let ps: Ps = serde_json::from_str(line)
                .map_err(|error| format!("docker ps printed what Trubbish can't read: {error}"))?;
            Ok(Container {
                name: ps.names,
                running: ps.state == "running",
                mounts: ps
                    .mounts
                    .split(',')
                    .filter(|mount| !mount.is_empty())
                    .map(str::to_owned)
                    .collect(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let build_cache = (!df.build_cache.is_empty()).then(|| BuildCache {
        size: df.build_cache.iter().map(|record| size(&record.size)).sum(),
        in_use: df.build_cache.iter().any(|record| record.in_use == "true"),
        last_used: df
            .build_cache
            .iter()
            .filter_map(|record| time(&record.last_used_at))
            .max()
            .unwrap_or(0),
    });
    Ok(Docker {
        volumes: df
            .volumes
            .into_iter()
            .map(|volume| Volume {
                size: size(&volume.size),
                name: volume.name,
            })
            .collect(),
        images: df
            .images
            .into_iter()
            .map(|image| Image {
                name: if image.repository == "<none>" {
                    image
                        .id
                        .trim_start_matches("sha256:")
                        .chars()
                        .take(12)
                        .collect()
                } else {
                    format!("{}:{}", image.repository, image.tag)
                },
                size: size(&image.size),
                unique: size(&image.unique_size),
                created: time(&image.created_at).unwrap_or(0),
                containers: image.containers.parse().unwrap_or(0),
                id: image.id,
            })
            .collect(),
        build_cache,
        containers,
    })
}

/// Docker's sizes, such as `130.6GB`, `430.1kB`, or `34B`, in bytes; Docker counts in thousands.
/// `N/A` and anything else it can't read is 0.
fn size(text: &str) -> u64 {
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let Ok(number) = number.parse::<f64>() else {
        return 0;
    };
    let scale = match unit.trim() {
        "B" | "" => 1e0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return 0,
    };
    (number * scale) as u64
}

/// Docker's times, such as `2026-12-22 22:11:47 -0800 PST` or
/// `2026-12-22 17:54:11.346556464 +0000 UTC`, in seconds since 1970.
fn time(text: &str) -> Option<i64> {
    let without_zone_name = text.rsplit_once(' ').map_or(text, |(rest, _)| rest);
    strtime::parse("%Y-%m-%d %H:%M:%S%.f %z", without_zone_name)
        .ok()?
        .to_timestamp()
        .ok()
        .map(Timestamp::as_second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_times_read_as_docker_prints_them() {
        assert_eq!(size("130.6GB"), 130_600_000_000);
        assert_eq!(size("430.1kB"), 430_100);
        assert_eq!(size("34B"), 34);
        assert_eq!(size("N/A"), 0);
        assert_eq!(time("2026-12-22 22:11:47 -0800 PST"), Some(1_798_006_307));
        assert_eq!(time("2026-12-23 06:11:47.5 +0000 UTC"), Some(1_798_006_307));
        assert_eq!(time("yesterday"), None);
    }

    #[test]
    fn it_reads_df_and_ps() {
        let df = r#"{"Images":[{"Containers":"1","CreatedAt":"2026-12-22 22:11:47 -0800 PST","ID":"sha256:0c49683a13bd2c0e","Repository":"<none>","Size":"6.37GB","Tag":"<none>","UniqueSize":"6.371GB"}],
            "Containers":[],
            "Volumes":[{"Links":"1","Name":"app_db","Size":"4.227GB"},{"Links":"0","Name":"0123abcd","Size":"N/A"}],
            "BuildCache":[{"InUse":"false","LastUsedAt":"2026-12-22 17:54:11.346556464 +0000 UTC","Size":"181MB"},{"InUse":"true","LastUsedAt":"2026-12-21 17:54:11 +0000 UTC","Size":"75.8MB"}]}"#;
        let ps = "{\"Names\":\"app-db-1\",\"State\":\"running\",\"Mounts\":\"/home/me/app/init.sql,app_db\"}\n{\"Names\":\"old\",\"State\":\"exited\",\"Mounts\":\"\"}\n";
        let docker = parse(df, ps).unwrap();
        assert_eq!(docker.images[0].name, "0c49683a13bd");
        assert_eq!(docker.images[0].unique, 6_371_000_000);
        assert_eq!(docker.images[0].containers, 1);
        assert_eq!(
            docker.volumes[1],
            Volume {
                name: "0123abcd".into(),
                size: 0
            }
        );
        assert_eq!(
            docker.build_cache,
            Some(BuildCache {
                size: 256_800_000,
                in_use: true,
                last_used: 1_797_962_051
            })
        );
        assert_eq!(
            docker.containers[0],
            Container {
                name: "app-db-1".into(),
                running: true,
                mounts: vec!["/home/me/app/init.sql".into(), "app_db".into()]
            }
        );
        assert!(docker.containers[1].mounts.is_empty());
    }
}
