//! What Prompting Time's storage helper holds for Trubbish on the cloud instance: the Check first
//! items a clean moved to its holding folder, `/data/held`, which Prompting Time deletes 7 days
//! after. `held` lists them for the page; `put-back <held id> --print | --expect <fingerprint>`
//! moves one back where it was once Matt confirms it, and the helper takes each confirmation once.

use std::fs;

use prompting_time_plugin::confirm::{self, Mode, Outcome, Refusal};

use crate::clean::{Error, shown};
use crate::page_types::{Held, HeldResponse};
use crate::{Result, disk, state, status};

/// The request Prompting Time shows before a put-back, in Trubbish's state folder.
const SHOWN: &str = "requests/put-back.txt";

/// `held`: what the helper holds for Trubbish, or none and `available: false` without it.
pub fn print() -> Result<()> {
    let response = match disk::helper_socket() {
        Some(socket) => HeldResponse {
            available: true,
            entries: disk::held(&socket)?,
        },
        None => HeldResponse {
            available: false,
            entries: Vec::new(),
        },
    };
    println!(
        "{}",
        serde_json::to_string(&response).expect("held entries are JSON")
    );
    Ok(())
}

/// `put-back <held id> --print | --expect <fingerprint>`.
pub fn put_back(held_id: &str, mode: &Mode) -> std::result::Result<(), Error> {
    if matches!(mode, Mode::Expect(_)) && eevee_os::agent::started_by_agent() {
        return Err(Error::Refused(
            "a chat's agent asked for this; only you put back what Prompting Time holds, on \
             Trubbish's page"
                .into(),
        ));
    }
    let Some(socket) = disk::helper_socket() else {
        return Err(Error::Refused(
            "Prompting Time holds nothing for Trubbish here: it holds Check first items only on \
             its cloud instance"
                .into(),
        ));
    };
    let entries = disk::held(&socket)?;
    let Some(entry) = entries.iter().find(|entry| entry.held_id == held_id) else {
        return Err(Error::Refused(format!(
            "Prompting Time holds nothing of Trubbish's as {}; it may be put back or deleted \
             already",
            shown(held_id)
        )));
    };
    let text = render(entry);
    let state = state::dir()?;
    let file = state.join(SHOWN);
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("can't make {}: {error}", parent.display()))?;
    }
    match confirm::confirm(
        mode,
        &text,
        &state,
        std::path::Path::new(SHOWN),
        &mut std::io::stdout(),
    ) {
        Ok(Outcome::Printed) => Ok(()),
        Ok(Outcome::Confirmed) => {
            let Mode::Expect(fingerprint) = mode else {
                unreachable!("only --expect confirms")
            };
            let path = shown(&entry.path);
            match disk::restore(&socket, held_id, fingerprint)? {
                Ok(()) => {
                    println!("Put back {path}.");
                    Ok(())
                }
                Err((code, message)) => Err(Error::Refused(match code.as_str() {
                    "occupied" => format!(
                        "something is at {path} now, so it stays held: {message} Move that away and \
                         put it back again"
                    ),
                    "gone" => format!("it stays held: {message}"),
                    "not_confirmed" => format!(
                        "Prompting Time's storage helper refused: {message} Put it back again to \
                         confirm it again"
                    ),
                    _ => format!("Prompting Time's storage helper refused: {message}"),
                })),
            }
        }
        Err(Refusal::Changed) => Err(Error::Changed),
        Err(Refusal::TooLarge { bytes }) => Err(Error::Refused(format!(
            "the request is {bytes} bytes, more than the 1 MiB Prompting Time shows"
        ))),
        Err(Refusal::Io(error)) => Err(Error::Refused(format!(
            "can't save {}: {error}",
            file.display()
        ))),
        Err(refusal) => Err(Error::Refused(refusal.to_string())),
    }
}

/// The request Prompting Time shows: where it goes back to, and the held ID, whole, which the
/// helper finds in it before it restores anything.
fn render(entry: &Held) -> String {
    let mut text = format!(
        "Put back {}\n  held ID {}\n  moved back from Prompting Time's holding folder to where it was: \
         {} in {} {}, held {}, deleted {} unless put back\n  refused if something is there now or \
         its folder is gone\n",
        shown(&entry.path),
        shown(&entry.held_id),
        status::gib(entry.bytes),
        entry.files,
        if entry.files == 1 { "file" } else { "files" },
        status::local_seconds(entry.held_at / 1000),
        status::local_seconds(entry.deletes_at / 1000),
    );
    if entry.lossy {
        text.push_str(
            "  its name isn't UTF-8, so it shows with \u{FFFD} for the bytes it can't show\n",
        );
    }
    text
}
