//! Command-line client commands. They talk to the running core over IPC.

use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use ic_proto::ipc::{DeviceView, IpcReply, IpcRequest, NodeEvent, StatusInfo};

use crate::ipc::Client;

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
            d.addr.as_deref().unwrap_or("-")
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
    }
}
