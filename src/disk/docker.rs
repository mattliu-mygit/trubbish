//! `Disk::docker` for `Direct`: what Docker holds, from `docker system df -v` (volumes, images,
//! build cache, each with its size) and `docker ps -a` (each container's state and mounts). Both
//! take a fraction of a second.
//!
//! It asks only a Docker that already runs. On a Mac, Docker's daemon runs in a VM (OrbStack's or
//! Docker Desktop's), and a scan every 6 hours must never be what starts one, nor depend on whether
//! a `docker` command would. So before running `docker`, Trubbish finds the endpoint the CLI would
//! use, as the CLI does (`DOCKER_HOST`, `DOCKER_CONTEXT`, then the current context in
//! `~/.docker`), reading files rather than running `docker context`, and sends `GET /_ping` to it:
//! a socket nothing listens on refuses at once, which means Docker isn't running. Only when the
//! daemon answers does Trubbish run `docker`, with `DOCKER_HOST` set to that endpoint. It finds
//! the program on PATH, else where Docker's installers put it, since an app started from the Dock
//! often has only `/usr/bin:/bin`; a daemon that answers with no program to ask is an error, so
//! the containers check counts what a container could use as in use.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use jiff::Timestamp;
use jiff::fmt::strtime;
use serde::Deserialize;

use super::command;
use super::{BuildCache, Container, Docker, Image, Volume};
use crate::Result;

/// Docker answers in well under a second; one that doesn't is stuck.
const LIMIT: Duration = Duration::from_secs(30);
/// How long the ping waits to connect and for a reply.
const PING: Duration = Duration::from_secs(2);
/// The endpoint of Docker's `default` context.
const DEFAULT_HOST: &str = "unix:///var/run/docker.sock";

/// What the Docker CLI reads to choose its endpoint, from this process's environment.
pub struct Env {
    pub docker_host: Option<String>,
    pub docker_context: Option<String>,
    /// `DOCKER_CONFIG`, else `~/.docker`.
    pub config: PathBuf,
}

impl Env {
    pub fn of_process(home: &Path) -> Env {
        let var = |name| {
            std::env::var(name)
                .ok()
                .filter(|value: &String| !value.is_empty())
        };
        Env {
            docker_host: var("DOCKER_HOST"),
            docker_context: var("DOCKER_CONTEXT"),
            config: var("DOCKER_CONFIG").map_or_else(|| home.join(".docker"), PathBuf::from),
        }
    }
}

/// Where Docker's installers put the `docker` program, for a Prompting Time started from the Dock,
/// whose PATH is often only `/usr/bin:/bin`; `~/.orbstack/bin/docker` too, under the home folder.
const KNOWN_PROGRAMS: &[&str] = &[
    "/usr/local/bin/docker",
    "/opt/homebrew/bin/docker",
    "/Applications/Docker.app/Contents/Resources/bin/docker",
];

/// None when Docker's daemon doesn't run. The daemon is asked first, so a `docker` program
/// missing from PATH can't make a running Docker look stopped.
pub fn read(home: &Path) -> Result<Option<Docker>> {
    let mut known: Vec<PathBuf> = vec![home.join(".orbstack/bin/docker")];
    known.extend(KNOWN_PROGRAMS.iter().map(PathBuf::from));
    let program = program(std::env::var_os("PATH").as_deref(), &known);
    read_with(program.as_deref(), &Env::of_process(home))
}

/// `read` with the `docker` program at `program`, None when there is none, and the environment
/// `env`. A daemon that answers when there is no program is an error, so the containers check
/// counts every folder a container could use as in use.
fn read_with(program: Option<&Path>, env: &Env) -> Result<Option<Docker>> {
    let host = endpoint(env)?;
    if !answers(&host) {
        return Ok(None);
    }
    let Some(program) = program else {
        return Err(format!(
            "Docker answers at {host}, but Trubbish can't find the docker program on PATH or in \
             ~/.orbstack/bin, {}",
            KNOWN_PROGRAMS.join(", ")
        ));
    };
    let docker = |args: &[&str]| {
        let mut docker = Command::new(program);
        docker
            .args(args)
            .env("DOCKER_HOST", &host)
            .env_remove("DOCKER_CONTEXT");
        command::stdout(docker, LIMIT).map_err(|error| format!("Docker didn't answer: {error}"))
    };
    let df = docker(&["system", "df", "-v", "--format", "{{json .}}"])?;
    let ps = docker(&["ps", "--all", "--no-trunc", "--format", "{{json .}}"])?;
    parse(&df, &ps).map(Some)
}

/// The endpoint the Docker CLI would use, such as `unix:///home/me/.orbstack/run/docker.sock`:
/// `DOCKER_HOST`, which the CLI takes over `DOCKER_CONTEXT` when both are set, else
/// `DOCKER_CONTEXT`'s, else the current context's in `config.json`, else the default socket.
fn endpoint(env: &Env) -> Result<String> {
    if let Some(host) = &env.docker_host {
        return Ok(host.clone());
    }
    let context = env
        .docker_context
        .clone()
        .or_else(|| current_context(&env.config));
    match context.as_deref() {
        None | Some("default") => Ok(DEFAULT_HOST.into()),
        Some(name) => context_host(&env.config, name),
    }
}

fn current_context(config: &Path) -> Option<String> {
    #[derive(Deserialize)]
    struct Config {
        #[serde(rename = "currentContext")]
        current_context: Option<String>,
    }
    let text = fs::read_to_string(config.join("config.json")).ok()?;
    serde_json::from_str::<Config>(&text).ok()?.current_context
}

/// The Docker endpoint of context `name`, from `<config>/contexts/meta/*/meta.json`.
fn context_host(config: &Path, name: &str) -> Result<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Meta {
        name: String,
        endpoints: Endpoints,
    }
    #[derive(Deserialize)]
    struct Endpoints {
        docker: Endpoint,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Endpoint {
        host: String,
    }
    let folder = config.join("contexts/meta");
    fs::read_dir(&folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| fs::read_to_string(entry.path().join("meta.json")).ok())
        .filter_map(|text| serde_json::from_str::<Meta>(&text).ok())
        .find(|meta| meta.name == name)
        .map(|meta| meta.endpoints.docker.host)
        .ok_or_else(|| format!("Docker's context {name} isn't in {}", folder.display()))
}

/// Whether a daemon listens at `host`: it connects and gets any reply to `GET /_ping` within
/// `PING`. A Unix socket nothing listens on refuses at once, and connecting starts nothing. An
/// endpoint other than a Unix socket or TCP, such as `ssh://`, runs no VM here, so it counts as
/// answering and the CLI says the rest.
fn answers(host: &str) -> bool {
    fn ping(mut stream: impl Read + Write) -> bool {
        let mut reply = [0u8; 16];
        stream
            .write_all(b"GET /_ping HTTP/1.0\r\nHost: docker\r\n\r\n")
            .is_ok()
            && stream.read(&mut reply).is_ok_and(|read| read > 0)
    }
    if let Some(path) = host.strip_prefix("unix://") {
        let Ok(stream) = UnixStream::connect(path) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(PING));
        let _ = stream.set_write_timeout(Some(PING));
        ping(stream)
    } else if let Some(address) = host.strip_prefix("tcp://") {
        let Some(address) = address
            .to_socket_addrs()
            .ok()
            .and_then(|mut all| all.next())
        else {
            return false;
        };
        let Ok(stream) = TcpStream::connect_timeout(&address, PING) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(PING));
        let _ = stream.set_write_timeout(Some(PING));
        ping(stream)
    } else {
        true
    }
}

/// The `docker` program: the first on `path` (PATH's value), else the first of `known` there is.
fn program(path: Option<&std::ffi::OsStr>, known: &[PathBuf]) -> Option<PathBuf> {
    path.into_iter()
        .flat_map(std::env::split_paths)
        .filter(|folder| !folder.as_os_str().is_empty())
        .map(|folder| folder.join("docker"))
        .chain(known.iter().cloned())
        .find(|candidate| candidate.is_file())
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
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    use super::*;

    fn env(config: &Path) -> Env {
        Env {
            docker_host: None,
            docker_context: None,
            config: config.to_owned(),
        }
    }

    /// A `~/.docker` whose current context is `orbstack`, at `socket`.
    fn docker_config(root: &Path, socket: &Path) -> PathBuf {
        let config = root.join("docker-config");
        fs::create_dir_all(config.join("contexts/meta/0123abcd")).unwrap();
        fs::write(
            config.join("config.json"),
            r#"{"auths": {}, "currentContext": "orbstack"}"#,
        )
        .unwrap();
        fs::write(
            config.join("contexts/meta/0123abcd/meta.json"),
            format!(
                r#"{{"Name":"orbstack","Metadata":{{}},"Endpoints":{{"docker":{{"Host":"unix://{}","SkipTLSVerify":false}}}}}}"#,
                socket.display()
            ),
        )
        .unwrap();
        config
    }

    /// A stand-in `docker` that notes each call and its DOCKER_HOST in `calls`, and prints an empty
    /// `docker system df -v` or `docker ps -a`.
    fn fake_docker(root: &Path) -> (PathBuf, PathBuf) {
        let (program, calls) = (root.join("docker"), root.join("calls"));
        fs::write(
            &program,
            format!(
                "#!/bin/sh\necho \"$1 $DOCKER_HOST\" >> '{}'\nif [ \"$1\" = system ]; then echo '{{\"Images\":[],\"Volumes\":[],\"BuildCache\":[]}}'; fi\n",
                calls.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        (program, calls)
    }

    /// A short folder for sockets, whose paths may hold at most about 100 bytes.
    fn short_folder() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("tb")
            .tempdir_in("/tmp")
            .unwrap()
    }

    #[test]
    fn the_endpoint_is_the_one_the_cli_would_use() {
        let folder = tempfile::tempdir().unwrap();
        let config = docker_config(folder.path(), Path::new("/run/orb.sock"));
        let mut env = env(&config);
        assert_eq!(endpoint(&env).unwrap(), "unix:///run/orb.sock");
        env.docker_host = Some("tcp://127.0.0.1:2375".into());
        assert_eq!(endpoint(&env).unwrap(), "tcp://127.0.0.1:2375");
        // DOCKER_HOST wins over DOCKER_CONTEXT, as the CLI's documentation says.
        env.docker_context = Some("missing".into());
        assert_eq!(endpoint(&env).unwrap(), "tcp://127.0.0.1:2375");
        env.docker_host = None;
        assert!(endpoint(&env).is_err());
        env.docker_context = Some("orbstack".into());
        assert_eq!(endpoint(&env).unwrap(), "unix:///run/orb.sock");
        env.docker_context = Some("default".into());
        assert_eq!(endpoint(&env).unwrap(), DEFAULT_HOST);
        let none = self::env(&folder.path().join("no-config"));
        assert_eq!(endpoint(&none).unwrap(), DEFAULT_HOST);
    }

    /// A VM that is stopped leaves its socket file with nothing listening: Trubbish never runs
    /// `docker`, which could start the VM, and reads Docker as not running.
    #[test]
    fn a_stopped_daemon_is_never_asked() {
        let folder = short_folder();
        let socket = folder.path().join("d.sock");
        drop(UnixListener::bind(&socket).unwrap());
        assert!(socket.exists(), "the socket file outlives its listener");
        let config = docker_config(folder.path(), &socket);
        let (program, calls) = fake_docker(folder.path());
        assert_eq!(read_with(Some(&program), &env(&config)).unwrap(), None);
        assert!(!calls.exists(), "docker ran");

        fs::remove_file(&socket).unwrap();
        assert_eq!(read_with(Some(&program), &env(&config)).unwrap(), None);
        assert!(!calls.exists(), "docker ran");
    }

    /// A daemon at `socket` that answers one ping, and returns the request it got.
    fn answering(socket: &Path) -> std::thread::JoinHandle<String> {
        let listener = UnixListener::bind(socket).unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 64];
            let _ = stream.read(&mut request);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK")
                .unwrap();
            String::from_utf8_lossy(&request).into_owned()
        })
    }

    /// A daemon that answers its ping is asked, at the endpoint that answered.
    #[test]
    fn a_running_daemon_is_asked_at_the_endpoint_that_answered() {
        let folder = short_folder();
        let socket = folder.path().join("d.sock");
        let daemon = answering(&socket);
        let config = docker_config(folder.path(), &socket);
        let (program, calls) = fake_docker(folder.path());
        let docker = read_with(Some(&program), &env(&config)).unwrap();
        assert_eq!(docker, Some(Docker::default()));
        assert!(daemon.join().unwrap().starts_with("GET /_ping"));
        let host = format!("unix://{}", socket.display());
        assert_eq!(
            fs::read_to_string(&calls).unwrap(),
            format!("system {host}\nps {host}\n")
        );
    }

    /// A Docker that runs while no `docker` program is on an empty PATH or in the known places
    /// is an error, which the containers check counts as in use, not as Docker not running.
    #[test]
    fn a_running_daemon_without_a_program_to_ask_is_an_error() {
        let folder = short_folder();
        let socket = folder.path().join("d.sock");
        let daemon = answering(&socket);
        let config = docker_config(folder.path(), &socket);
        let missing = [folder.path().join("nowhere/docker")];
        let program = program(Some(std::ffi::OsStr::new("")), &missing);
        assert_eq!(program, None);
        let error = read_with(program.as_deref(), &env(&config)).unwrap_err();
        assert!(error.contains("can't find the docker program"), "{error}");
        assert!(daemon.join().unwrap().starts_with("GET /_ping"));
    }

    /// PATH first, then the known places, in order.
    #[test]
    fn the_program_is_found_on_path_then_in_the_known_places() {
        let folder = tempfile::tempdir().unwrap();
        let (on_path, known) = (folder.path().join("bin"), folder.path().join("orbstack"));
        for place in [&on_path, &known] {
            fs::create_dir_all(place).unwrap();
            fake_docker(place);
        }
        let known = [folder.path().join("absent/docker"), known.join("docker")];
        assert_eq!(
            program(Some(on_path.as_os_str()), &known),
            Some(on_path.join("docker"))
        );
        assert_eq!(
            program(Some(std::ffi::OsStr::new("/usr/bin:/bin")), &known),
            Some(known[1].clone())
        );
        assert_eq!(program(None, &known), Some(known[1].clone()));
    }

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
