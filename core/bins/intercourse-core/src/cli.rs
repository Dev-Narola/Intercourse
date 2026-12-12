//! Command-line client commands. They talk to the running core over IPC.

use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use ic_core::human_bytes;
use ic_proto::ipc::{CameraFeed, DeviceView, IpcReply, IpcRequest, NodeEvent, StatusInfo};
use ic_proto::CameraOpts;

use ic_app::ipc::Client;

fn short(id: &str) -> &str {
    &id[..id.len().min(8)]
}

async fn status_info(c: &mut Client) -> Result<StatusInfo> {
    match c.call(&IpcRequest::Status).await? {
        IpcReply::Status(s) => Ok(s),
        other => bail!("unexpected reply: {other:?}"),
    }
}

async fn device_list(c: &mut Client) -> Result<Vec<DeviceView>> {
    match c.call(&IpcRequest::Devices).await? {
        IpcReply::Devices(d) => Ok(d),
        other => bail!("unexpected reply: {other:?}"),
    }
}

pub async fn status(ipc: &str) -> Result<()> {
    let mut c = Client::connect(ipc).await?;
    let s = status_info(&mut c).await?;
    println!("{} ({})", s.device.name, s.device.platform.display());
    println!("  id        {}", s.device.id);
    let addrs = if s.addrs.is_empty() { "no network".to_string() } else { s.addrs.join(", ") };
    println!("  address   {addrs}  (UDP {})", s.port);
    println!("  devices   {} paired, {} online", s.paired, s.online);
    println!("  clipboard {}", if s.clipboard { "shared" } else { "not shared" });
    println!("  files to  {}", s.downloads);
    for f in &s.pending_files {
        println!(
            "  waiting   {} wants to send {} file(s), {}  ->  intercourse-core accept-files {}",
            f.from_name,
            f.file_count,
            human_bytes(f.total_bytes),
            f.transfer_id
        );
    }
    println!("  data      {}", s.data_dir);
    for p in &s.pending_pairs {
        println!(
            "  waiting   pairing {} with {}, code {}  ->  intercourse-core accept {}",
            p.pair_id, p.device.name, p.code, p.pair_id
        );
    }
    Ok(())
}

fn print_devices(list: &[DeviceView]) {
    if list.is_empty() {
        println!("No devices yet. Run `intercourse-core discover` on both devices,");
        println!("then `intercourse-core pair <name or IP>` on one of them.");
        return;
    }
    println!("{:<8} {:<24} {:<8} {:<9} ADDRESS", "STATUS", "NAME", "SYSTEM", "ID");
    for d in list {
        let status = match (d.paired, d.online) {
            (true, true) => "online",
            (true, false) => "offline",
            (false, _) => "nearby",
        };
        println!(
            "{:<8} {:<24} {:<8} {:<9} {}",
            status,
            d.info.name,
            d.info.platform.display(),
            short(&d.info.id),
            match (d.addr.as_deref(), d.cable) {
                (Some(a), true) => format!("{a} (cable)"),
                (Some(a), false) => a.to_string(),
                (None, _) => "-".into(),
            }
        );
    }
}

pub async fn devices(ipc: &str) -> Result<()> {
    let mut c = Client::connect(ipc).await?;
    print_devices(&device_list(&mut c).await?);
    Ok(())
}

/// Announce, listen for a few seconds, then list what's around.
pub async fn discover(ipc: &str) -> Result<()> {
    let mut events = Client::connect(ipc).await?;
    events.watch().await?;
    let mut c = Client::connect(ipc).await?;
    c.call(&IpcRequest::Discover).await?;
    println!("Looking for devices on this network...");
    let _ = tokio::time::timeout(Duration::from_secs(4), async {
        while let Ok(ev) = events.next_event().await {
            if let NodeEvent::DeviceFound(d) = ev {
                println!("  found {} ({})", d.info.name, d.info.platform.display());
            }
        }
    })
    .await;
    println!();
    print_devices(&device_list(&mut c).await?);
    Ok(())
}

async fn ask_yes_no(prompt: &'static str) -> Result<bool> {
    tokio::task::spawn_blocking(move || {
        use std::io::Write;
        print!("{prompt}");
        std::io::stdout().flush()?;
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        let a = line.trim().to_lowercase();
        Ok(a == "y" || a == "yes")
    })
    .await?
}

pub async fn pair(ipc: &str, target: &str) -> Result<()> {
    let mut events = Client::connect(ipc).await?;
    events.watch().await?;
    let mut c = Client::connect(ipc).await?;
    let pair_id = match c.call(&IpcRequest::Pair { target: target.to_string() }).await? {
        IpcReply::PairStarted { pair_id } => pair_id,
        other => bail!("unexpected reply: {other:?}"),
    };
    println!("Contacting {target}...");
    loop {
        match events.next_event().await? {
            NodeEvent::PairPrompt(p) if p.pair_id == pair_id => {
                println!();
                println!("  Pairing with {} ({})", p.device.name, p.device.platform.display());
                println!();
                println!("        {}", p.code);
                println!();
                println!("  Check that {} shows the same code.", p.device.name);
                let answer = ask_yes_no("  Do the codes match? [y/N] ");
                tokio::pin!(answer);
                loop {
                    tokio::select! {
                        yes = &mut answer => {
                            let yes = yes?;
                            c.call(&IpcRequest::PairDecision { pair_id, accept: yes }).await?;
                            if !yes {
                                println!("Cancelled.");
                                return Ok(());
                            }
                            println!("Waiting for {}...", p.device.name);
                            break;
                        }
                        ev = events.next_event() => {
                            if let NodeEvent::PairFinished { pair_id: id, ok: false, message, .. } = ev? {
                                if id == pair_id {
                                    println!();
                                    return Err(anyhow!(message));
                                }
                            }
                        }
                    }
                }
            }
            NodeEvent::PairFinished { pair_id: id, ok, message, .. } if id == pair_id => {
                return if ok {
                    println!("{message}.");
                    Ok(())
                } else {
                    Err(anyhow!(message))
                };
            }
            _ => {}
        }
    }
}

/// Answers an incoming pairing request.
pub async fn decide(ipc: &str, pair_id: Option<u64>, accept: bool) -> Result<()> {
    let mut c = Client::connect(ipc).await?;
    let pair_id = match pair_id {
        Some(id) => id,
        None => {
            let pending = status_info(&mut c).await?.pending_pairs;
            match pending.as_slice() {
                [] => bail!("nothing is waiting to pair"),
                [one] => {
                    println!("Pairing with {}, code {}", one.device.name, one.code);
                    one.pair_id
                }
                many => bail!(
                    "several pairings are waiting; add the number: {}",
                    many.iter()
                        .map(|p| format!("{} ({})", p.pair_id, p.device.name))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            }
        }
    };
    c.call(&IpcRequest::PairDecision { pair_id, accept }).await?;
    println!("{}", if accept { "Accepted." } else { "Declined." });
    Ok(())
}

pub async fn unpair(ipc: &str, device: &str) -> Result<()> {
    let mut c = Client::connect(ipc).await?;
    c.call(&IpcRequest::Unpair { device: device.to_string() }).await?;
    println!("Removed.");
    Ok(())
}

pub async fn rename(ipc: &str, name: &str) -> Result<()> {
    let mut c = Client::connect(ipc).await?;
    c.call(&IpcRequest::Rename { name: name.to_string() }).await?;
    println!("This device is now called \"{name}\".");
    Ok(())
}

pub async fn clipboard(ipc: &str, on: bool) -> Result<()> {
    let mut c = Client::connect(ipc).await?;
    c.call(&IpcRequest::SetClipboardSync { on }).await?;
    println!("Clipboard sharing is {}.", if on { "on" } else { "off" });
    Ok(())
}

pub async fn send(ipc: &str, device: &str, paths: &[String]) -> Result<()> {
    // The core runs in another folder: send absolute paths.
    let paths = paths
        .iter()
        .map(|p| std::path::absolute(p).map(|a| a.display().to_string()).map_err(|e| anyhow!("{p}: {e}")))
        .collect::<Result<Vec<_>>>()?;
    let mut events = Client::connect(ipc).await?;
    events.watch().await?;
    let mut c = Client::connect(ipc).await?;
    let id = match c.call(&IpcRequest::SendFiles { device: device.to_string(), paths }).await? {
        IpcReply::TransferStarted { transfer_id } => transfer_id,
        other => bail!("unexpected reply: {other:?}"),
    };
    println!("Waiting for {device} to accept...");
    loop {
        match events.next_event().await? {
            NodeEvent::TransferProgress { transfer_id, done_bytes, total_bytes, .. } if transfer_id == id => {
                use std::io::Write;
                let pct = (done_bytes * 100).checked_div(total_bytes).unwrap_or(100);
                print!("\r  {pct:>3}%  {} of {}      ", human_bytes(done_bytes), human_bytes(total_bytes));
                std::io::stdout().flush()?;
            }
            NodeEvent::TransferFinished { transfer_id, ok, message, .. } if transfer_id == id => {
                println!();
                return if ok {
                    println!("{message}.");
                    Ok(())
                } else {
                    Err(anyhow!(message))
                };
            }
            _ => {}
        }
    }
}

/// Answers a file offer (when a device's files permission is "Ask").
pub async fn file_decide(ipc: &str, id: Option<u64>, accept: bool) -> Result<()> {
    let mut c = Client::connect(ipc).await?;
    let id = match id {
        Some(id) => id,
        None => {
            let pending = status_info(&mut c).await?.pending_files;
            match pending.as_slice() {
                [] => bail!("no files are waiting"),
                [one] => one.transfer_id,
                many => bail!(
                    "several offers are waiting; add the number: {}",
                    many.iter()
                        .map(|f| format!("{} ({})", f.transfer_id, f.from_name))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            }
        }
    };
    c.call(&IpcRequest::FileDecision { transfer_id: id, accept }).await?;
    println!("{}", if accept { "Accepted." } else { "Declined." });
    Ok(())
}

pub enum SoundCmd {
    Show,
    /// `None` = back to this device's speakers.
    Route(Option<String>),
    Follow(bool),
}

pub async fn sound(ipc: &str, cmd: SoundCmd) -> Result<()> {
    let mut c = Client::connect(ipc).await?;
    let req = match cmd {
        SoundCmd::Show => IpcRequest::SoundStatus,
        SoundCmd::Route(target) => IpcRequest::SetSoundRoute { target },
        SoundCmd::Follow(on) => IpcRequest::SetSoundFollow { on },
    };
    let info = match c.call(&req).await? {
        IpcReply::Sound(s) => s,
        other => bail!("unexpected reply: {other:?}"),
    };
    let names = device_list(&mut c).await?;
    let name = |id: &str| {
        names
            .iter()
            .find(|d| d.info.id == id)
            .map(|d| d.info.name.clone())
            .unwrap_or_else(|| short(id).to_string())
    };
    if !info.can_send {
        println!("This device can't send its sound.");
    } else {
        match &info.sending_to {
            Some(id) => println!("Sound plays on {} (speakers here are muted)", name(id)),
            None => println!("Sound plays here"),
        }
        println!(
            "Follow earbuds: {}",
            if info.follow { "on (moves to a device when earbuds connect to it)" } else { "off" }
        );
    }
    for id in &info.playing_from {
        println!("Playing sound from {}", name(id));
    }
    Ok(())
}

/// Saves a device's camera as raw H.264 (VLC and ffplay open it) until Ctrl+C.
pub async fn camera(ipc: &str, device: &str, out: &str) -> Result<()> {
    use std::io::Write;
    use tokio::io::AsyncWriteExt;
    let c = Client::connect(ipc).await?;
    let (mut feed, _control) = c.watch_camera(device, CameraOpts::default()).await?;
    let mut file = tokio::fs::File::create(out).await?;
    let (mut frames, mut bytes) = (0u64, 0u64);
    loop {
        tokio::select! {
            f = feed.next() => match f? {
                CameraFeed::Waiting => println!("Asking {device} for its camera (it may ask on the phone)..."),
                CameraFeed::Started { width, height } => {
                    println!("Receiving {width}x{height}, saving to {out}. Ctrl+C to stop.")
                }
                CameraFeed::Frame { data, .. } => {
                    file.write_all(&data).await?;
                    frames += 1;
                    bytes += data.len() as u64;
                    if frames % 30 == 0 {
                        print!("\r  {frames} frames, {}   ", human_bytes(bytes));
                        std::io::stdout().flush()?;
                    }
                }
                CameraFeed::Stopped { message } => {
                    println!();
                    bail!(message)
                }
            },
            _ = tokio::signal::ctrl_c() => {
                file.flush().await?;
                println!();
                println!("Saved {frames} frames to {out}.");
                return Ok(());
            }
        }
    }
}

pub async fn watch(ipc: &str) -> Result<()> {
    let mut events = Client::connect(ipc).await?;
    events.watch().await?;
    println!("Watching (Ctrl+C to stop)...");
    loop {
        print_event(&events.next_event().await?);
    }
}

fn print_event(e: &NodeEvent) {
    match e {
        NodeEvent::DeviceFound(d) => println!(
            "found     {} ({}) at {}  ->  intercourse-core pair {}",
            d.info.name,
            d.info.platform.display(),
            d.addr.as_deref().unwrap_or("?"),
            short(&d.info.id)
        ),
        NodeEvent::DeviceLost { id } => println!("gone      {}", short(id)),
        NodeEvent::DeviceOnline { name, .. } => println!("online    {name}"),
        NodeEvent::DeviceOffline { name, .. } => println!("offline   {name}"),
        NodeEvent::DeviceState { .. } => {}
        NodeEvent::PairPrompt(p) if p.incoming => println!(
            "pairing   {} wants to pair, code {}  ->  intercourse-core accept {}",
            p.device.name, p.code, p.pair_id
        ),
        NodeEvent::PairPrompt(p) => println!("pairing   with {}, code {}", p.device.name, p.code),
        NodeEvent::PairFinished { ok: true, message, .. } => println!("paired    {message}"),
        NodeEvent::PairFinished { ok: false, message, .. } => println!("failed    {message}"),
        NodeEvent::Unpaired { name, .. } => println!("unpaired  {name}"),
        NodeEvent::ClipReceived { from, chars } => println!("clipboard {chars} characters from {from}"),
        NodeEvent::FileOffer(f) => println!(
            "files     {} wants to send {} file(s), {}  ->  intercourse-core accept-files {}",
            f.from_name,
            f.file_count,
            human_bytes(f.total_bytes),
            f.transfer_id
        ),
        NodeEvent::TransferProgress { .. } => {}
        NodeEvent::TransferFinished { ok, message, saved_to, .. } => {
            let tag = if *ok { "files" } else { "failed" };
            match saved_to {
                Some(path) => println!("{tag:<9} {message} -> {path}"),
                None => println!("{tag:<9} {message}"),
            }
        }
        NodeEvent::CameraWanted { name, opts: Some(_), .. } => println!("camera    {name} wants this camera"),
        NodeEvent::CameraWanted { .. } => {}
        NodeEvent::Camera { device, live, sending } => println!(
            "camera    {} {} {}",
            if *sending { "to" } else { "from" },
            short(device),
            if *live { "started" } else { "stopped" }
        ),
        NodeEvent::Sound(s) => match &s.sending_to {
            Some(id) => println!("sound     plays on {}", short(id)),
            None => println!("sound     plays here"),
        },
        NodeEvent::Control(c) => match (&c.controlling, &c.controlled_by, &c.typing_to) {
            (Some(id), _, _) => println!("mouse     controls {}", short(id)),
            (None, Some(id), _) => println!("mouse     controlled by {}", short(id)),
            (None, None, Some(id)) => println!("mouse     here; the keyboard types on {}", short(id)),
            (None, None, None) => println!("mouse     here"),
        },
        NodeEvent::ControlNotice { message, .. } => println!("mouse     {message}"),
        NodeEvent::ScreenWanted { name, opts: Some(_), .. } => {
            println!("screen    {name} wants to see this screen")
        }
        NodeEvent::ScreenWanted { .. } => {}
        NodeEvent::Screen { device, live, sending } => println!(
            "screen    {} {} {}",
            if *sending { "shared with" } else { "from" },
            short(device),
            if *live { "started" } else { "stopped" }
        ),
    }
}

/// Shows or sets where the devices are, left to right.
pub async fn layout(ipc: &str, row: &[String]) -> Result<()> {
    let mut c = Client::connect(ipc).await?;
    let req =
        if row.is_empty() { IpcRequest::ControlStatus } else { IpcRequest::SetLayout { row: row.to_vec() } };
    let IpcReply::Control(info) = c.call(&req).await? else { bail!("unexpected reply") };
    let IpcReply::Devices(devices) = c.call(&IpcRequest::Devices).await? else { bail!("unexpected reply") };
    let IpcReply::Status(status) = c.call(&IpcRequest::Status).await? else { bail!("unexpected reply") };
    let name = |id: &String| {
        if *id == status.device.id {
            format!("[{}]", status.device.name)
        } else {
            devices
                .iter()
                .find(|d| d.info.id == *id)
                .map_or_else(|| short(id).to_string(), |d| d.info.name.clone())
        }
    };
    if info.row.len() < 2 {
        println!(
            "No devices next to this one yet. Example: intercourse-core layout \"{}\" Phone",
            status.device.name
        );
    } else {
        println!("Left to right: {}", info.row.iter().map(name).collect::<Vec<_>>().join("  |  "));
        println!("Push the mouse past a side edge to move on; Ctrl+Alt+Shift+H brings it back.");
    }
    if let Some(id) = &info.controlling {
        println!("The mouse and keyboard are on {} now.", name(id));
    } else if let Some(id) = &info.typing_to {
        println!("The keyboard types on {} now (the pointer was last used there).", name(id));
    }
    Ok(())
}
