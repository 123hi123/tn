use anyhow::{bail, Context, Result};
use clap::Parser;
use colored::Colorize;
use reqwest::{Client, Proxy};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};
use tokio::time::sleep;

const LATENCY_URL: &str = "https://www.gstatic.com/generate_204";
const DOWNLOAD_URL: &str = "https://speed.cloudflare.com/__down?bytes=2000000";
const MIHOMO_PORT: u16 = 17890;

#[derive(Parser)]
#[command(name = "tn", version, about = "Test Node — 節點穩定度測試工具")]
struct Cli {
    /// Clash 訂閱 URL
    url: String,

    /// 測試時長（秒）
    #[arg(short, long, default_value_t = 120)]
    duration: u64,

    /// 採樣間隔（秒）
    #[arg(short, long, default_value_t = 10)]
    interval: u64,
}

struct Sample {
    success: bool,
    ttfb: Duration,
    total: Duration,
    dl_kbps: f64,
}

// ── mihomo core management ──────────────────────────────────

fn tn_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join(".local/share/tn")
}

async fn ensure_mihomo() -> Result<PathBuf> {
    let bin = tn_dir().join("mihomo");
    if bin.exists() {
        return Ok(bin);
    }

    std::fs::create_dir_all(tn_dir())?;
    eprintln!("{}", "首次執行：正在下載 mihomo 核心...".yellow());

    let api_url = "https://api.github.com/repos/MetaCubeX/mihomo/releases/latest";
    let resp: serde_json::Value = reqwest::Client::new()
        .get(api_url)
        .header("User-Agent", "tn")
        .send()
        .await?
        .json()
        .await?;

    let arch = if cfg!(target_arch = "x86_64") {
        "amd64-compatible"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        bail!("不支援的 CPU 架構");
    };

    let download_url = resp["assets"]
        .as_array()
        .context("no assets")?
        .iter()
        .filter_map(|a| a["browser_download_url"].as_str())
        .find(|u| u.contains(&format!("linux-{arch}")) && u.ends_with(".gz") && !u.contains("deb"))
        .context("找不到對應的 mihomo 二進位檔")?
        .to_string();

    eprintln!("  下載: {download_url}");

    let gz_bytes = reqwest::get(&download_url).await?.bytes().await?;
    let decoder = flate2::read::GzDecoder::new(&gz_bytes[..]);
    let mut out = std::fs::File::create(&bin)?;
    std::io::copy(&mut std::io::BufReader::new(decoder), &mut out)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755))?;
    }

    eprintln!("{}", "  mihomo 已就緒".green());
    Ok(bin)
}

fn generate_mihomo_config(proxy_yaml: &serde_yaml::Value, proxy_name: &str) -> Result<String> {
    let mut cfg = serde_yaml::Mapping::new();
    cfg.insert("mixed-port".into(), MIHOMO_PORT.into());
    cfg.insert("allow-lan".into(), serde_yaml::Value::Bool(false));
    cfg.insert("mode".into(), "global".into());
    cfg.insert("log-level".into(), "silent".into());
    cfg.insert("ipv6".into(), serde_yaml::Value::Bool(false));
    cfg.insert(
        "proxies".into(),
        serde_yaml::Value::Sequence(vec![proxy_yaml.clone()]),
    );

    let mut pg = serde_yaml::Mapping::new();
    pg.insert("name".into(), "PROXY".into());
    pg.insert("type".into(), "select".into());
    pg.insert(
        "proxies".into(),
        serde_yaml::Value::Sequence(vec![proxy_name.into()]),
    );
    cfg.insert(
        "proxy-groups".into(),
        serde_yaml::Value::Sequence(vec![serde_yaml::Value::Mapping(pg)]),
    );
    cfg.insert(
        "rules".into(),
        serde_yaml::Value::Sequence(vec!["MATCH,PROXY".into()]),
    );

    serde_yaml::to_string(&serde_yaml::Value::Mapping(cfg)).context("生成設定檔失敗")
}

async fn start_mihomo(mihomo_bin: &PathBuf, config_yaml: &str) -> Result<Child> {
    let config_dir = tn_dir().join("runtime");
    std::fs::create_dir_all(&config_dir)?;
    std::fs::write(config_dir.join("config.yaml"), config_yaml)?;

    let child = Command::new(mihomo_bin)
        .arg("-d")
        .arg(&config_dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("啟動 mihomo 失敗")?;

    sleep(Duration::from_millis(1500)).await;
    Ok(child)
}

// ── testing logic ───────────────────────────────────────────

async fn run_one_round(client: &Client) -> Sample {
    let start = Instant::now();

    let lat_ok = match client
        .get(LATENCY_URL)
        .timeout(Duration::from_secs(15))
        .send()
        .await
    {
        Ok(r) => matches!(r.status().as_u16(), 200 | 204),
        Err(_) => false,
    };
    let ttfb = start.elapsed();

    if !lat_ok {
        return Sample {
            success: false,
            ttfb: Duration::ZERO,
            total: ttfb,
            dl_kbps: 0.0,
        };
    }

    let dl_start = Instant::now();
    let dl_kbps = match client
        .get(DOWNLOAD_URL)
        .timeout(Duration::from_secs(20))
        .send()
        .await
    {
        Ok(resp) => match resp.bytes().await {
            Ok(bytes) => {
                let secs = dl_start.elapsed().as_secs_f64();
                if secs > 0.0 {
                    bytes.len() as f64 / 1024.0 / secs
                } else {
                    0.0
                }
            }
            Err(_) => 0.0,
        },
        Err(_) => 0.0,
    };

    Sample {
        success: true,
        ttfb,
        total: start.elapsed(),
        dl_kbps,
    }
}

fn print_report(samples: &[Sample], elapsed_secs: u64) {
    let total = samples.len();
    let ok: Vec<&Sample> = samples.iter().filter(|s| s.success).collect();
    let ok_n = ok.len();
    let fail_n = total - ok_n;
    let ok_pct = ok_n as f64 / total as f64 * 100.0;
    let loss_pct = fail_n as f64 / total as f64 * 100.0;

    println!();
    println!("{}", "==========================================".bold());
    println!("{}", " 測試結束 — 統計報告".bold());
    println!("{}", "==========================================".bold());
    println!();

    println!("{}", "1. 連通性 (Connectivity)".bold());
    println!("   總測試次數: {total}");
    println!("   成功: {ok_n} / 失敗: {fail_n}");
    println!("   成功率: {ok_pct:.2}%");
    println!();

    if ok.is_empty() {
        println!("{}", "所有測試均失敗，無法產生統計報告。".red().bold());
        return;
    }

    let mut lats: Vec<f64> = ok.iter().map(|s| s.ttfb.as_secs_f64() * 1000.0).collect();
    lats.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let lat_min = lats[0];
    let lat_max = *lats.last().unwrap();
    let lat_avg = lats.iter().sum::<f64>() / lats.len() as f64;
    let p95_idx = ((lats.len() as f64 * 0.95).ceil() as usize).saturating_sub(1);
    let lat_p95 = lats[p95_idx.min(lats.len() - 1)];
    let variance = lats.iter().map(|l| (l - lat_avg).powi(2)).sum::<f64>() / lats.len() as f64;
    let jitter = variance.sqrt();

    println!("{}", "2. 延遲 (Latency) — HTTP TTFB".bold());
    println!("   樣本數:  {}", lats.len());
    println!("   最低:    {lat_min:.0}ms");
    println!("   最高:    {lat_max:.0}ms");
    println!("   平均:    {lat_avg:.0}ms");
    println!("   P95:     {lat_p95:.0}ms");
    println!();

    println!("{}", "3. 抖動 (Jitter)".bold());
    println!("   標準差:  {jitter:.0}ms");
    let jg = grade_color(jitter, 20.0, 50.0, 100.0, "< 20ms", "20-50ms", "50-100ms", "> 100ms");
    println!("   評級:    {jg}");
    println!();

    println!("{}", "4. 丟包率 (Packet Loss)".bold());
    println!("   丟包率:  {loss_pct:.2}%");
    let lg = grade_color(loss_pct, 1.0, 5.0, 10.0, "< 1%", "1-5%", "5-10%", "> 10%");
    println!("   評級:    {lg}");
    println!();

    let speeds: Vec<f64> = ok.iter().map(|s| s.dl_kbps).filter(|s| *s > 0.0).collect();
    let dl_avg = if speeds.is_empty() {
        0.0
    } else {
        let dl_min = speeds.iter().cloned().fold(f64::MAX, f64::min);
        let dl_max = speeds.iter().cloned().fold(0.0f64, f64::max);
        let avg = speeds.iter().sum::<f64>() / speeds.len() as f64;

        println!("{}", "5. 下載速度 (Download Speed) — 2MB".bold());
        println!("   樣本數:  {}", speeds.len());
        println!("   最低:    {dl_min:.0} KB/s");
        println!("   最高:    {dl_max:.0} KB/s");
        println!("   平均:    {avg:.0} KB/s");
        let dg = grade_color_rev(avg, 5000.0, 1000.0, 500.0, "> 5MB/s", "1-5MB/s", "0.5-1MB/s", "< 500KB/s");
        println!("   評級:    {dg}");
        println!();
        avg
    };

    println!("{}", "6. 長期穩定性 (Overall Stability)".bold());
    println!("   測試時長:   {}m {}s", elapsed_secs / 60, elapsed_secs % 60);
    println!("   連通成功率: {ok_pct:.2}%");
    println!("   延遲抖動:   {jitter:.0}ms");
    println!("   丟包率:     {loss_pct:.2}%");
    println!();

    let s_conn = if ok_pct >= 99.0 { 30 } else if ok_pct >= 95.0 { 25 } else if ok_pct >= 90.0 { 15 } else { 5 };
    let s_lat = if lat_avg < 200.0 { 25 } else if lat_avg < 500.0 { 20 } else if lat_avg < 1000.0 { 10 } else { 5 };
    let s_jit = if jitter < 20.0 { 20 } else if jitter < 50.0 { 15 } else if jitter < 100.0 { 10 } else { 5 };
    let s_loss = if loss_pct < 1.0 { 15 } else if loss_pct < 5.0 { 10 } else { 5 };
    let s_dl = if dl_avg > 5000.0 { 10 } else if dl_avg > 1000.0 { 8 } else if dl_avg > 500.0 { 5 } else { 2 };
    let score = s_conn + s_lat + s_jit + s_loss + s_dl;

    println!("{}", "==========================================".bold());
    println!("{}", " 綜合評級".bold());
    println!("{}", "==========================================".bold());

    let (grade_str, gc) = match score {
        90..=100 => ("A+ (極優秀)", "g"),
        80..=89 => ("A  (優秀)", "g"),
        70..=79 => ("B  (良好)", "y"),
        60..=69 => ("C  (一般)", "y"),
        40..=59 => ("D  (差)", "r"),
        _ => ("F  (不可用)", "r"),
    };

    println!(" 總分: {}/100", score.to_string().bold());
    println!(
        " 等級: {}",
        match gc {
            "g" => grade_str.green().bold(),
            "y" => grade_str.yellow().bold(),
            _ => grade_str.red().bold(),
        }
    );
    println!();
    println!("   連通性: {s_conn}/30");
    println!("   延遲:   {s_lat}/25");
    println!("   抖動:   {s_jit}/20");
    println!("   丟包:   {s_loss}/15");
    println!("   速度:   {s_dl}/10");
}

fn grade_color(val: f64, t1: f64, t2: f64, t3: f64, l1: &str, l2: &str, l3: &str, l4: &str) -> String {
    if val < t1 { format!("優秀 ({l1})").green().to_string() }
    else if val < t2 { format!("良好 ({l2})").yellow().to_string() }
    else if val < t3 { format!("一般 ({l3})").truecolor(255, 165, 0).to_string() }
    else { format!("差 ({l4})").red().to_string() }
}

fn grade_color_rev(val: f64, t1: f64, t2: f64, t3: f64, l1: &str, l2: &str, l3: &str, l4: &str) -> String {
    if val > t1 { format!("優秀 ({l1})").green().to_string() }
    else if val > t2 { format!("良好 ({l2})").yellow().to_string() }
    else if val > t3 { format!("一般 ({l3})").truecolor(255, 165, 0).to_string() }
    else { format!("差 ({l4})").red().to_string() }
}

// ── run test on a proxy ─────────────────────────────────────

async fn run_test(proxy_url: &str, name: &str, ptype: &str, server: &str, port: u16, duration: u64, interval: u64) -> Result<()> {
    println!("{}", "==========================================".bold());
    println!(" 測試節點: {} ({})", name.bold(), ptype);
    println!(" 伺服器:   {server}:{port}");
    println!(" 測試時長: {duration}s");
    println!(" 採樣間隔: {interval}s");
    println!("{}", "==========================================".bold());
    println!();

    let client = Client::builder()
        .proxy(Proxy::all(proxy_url).context("無法建立代理")?)
        .build()?;

    let start = Instant::now();
    let mut samples = Vec::new();
    let mut round = 0u32;

    println!(
        "{}",
        format!(
            " {:>5} | {:>4} | {:>9} | {:>11} | {:>14} | {}",
            "ROUND", "狀態", "TTFB", "總延遲", "下載速度", "累計成功率"
        )
        .bold()
    );
    println!("-------+------+-----------+-------------+----------------+-----------");

    loop {
        if start.elapsed() >= Duration::from_secs(duration) {
            break;
        }
        round += 1;

        let sample = run_one_round(&client).await;
        let remaining = duration.saturating_sub(start.elapsed().as_secs());

        let (status, ttfb_s, dl_s) = if sample.success {
            (
                " OK ".green().to_string(),
                format!("{:.0}ms", sample.ttfb.as_secs_f64() * 1000.0),
                format!("{:.0}KB/s", sample.dl_kbps),
            )
        } else {
            ("FAIL".red().to_string(), "—".into(), "—".into())
        };
        let total_s = format!("{:.0}ms", sample.total.as_secs_f64() * 1000.0);

        samples.push(sample);
        let ok_so_far = samples.iter().filter(|s| s.success).count();
        let rate = ok_so_far as f64 / samples.len() as f64 * 100.0;

        println!(
            " {:>5} | {:<4} | {:>9} | {:>11} | {:>14} | {:.1}%  [{}s]",
            round, status, ttfb_s, total_s, dl_s, rate, remaining
        );

        if start.elapsed() >= Duration::from_secs(duration) {
            break;
        }
        sleep(Duration::from_secs(interval)).await;
    }

    print_report(&samples, start.elapsed().as_secs());
    Ok(())
}

// ── main ────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    eprintln!("{}", "正在取得訂閱...".dimmed());
    let sub_text = reqwest::get(&cli.url)
        .await
        .context("無法取得訂閱 URL")?
        .text()
        .await?;

    let raw: serde_yaml::Value =
        serde_yaml::from_str(&sub_text).context("無法解析 Clash YAML")?;

    let proxies = raw
        .get("proxies")
        .and_then(|v| v.as_sequence())
        .context("訂閱中沒有 proxies 欄位")?;

    if proxies.is_empty() {
        bail!("訂閱中沒有找到任何代理節點");
    }

    println!("找到 {} 個節點\n", proxies.len());

    let mut mihomo_bin: Option<PathBuf> = None;

    for proxy_val in proxies {
        let name = proxy_val.get("name").and_then(|v| v.as_str()).unwrap_or("unknown");
        let ptype = proxy_val.get("type").and_then(|v| v.as_str()).unwrap_or("unknown");
        let server = proxy_val.get("server").and_then(|v| v.as_str()).unwrap_or("?");
        let port = proxy_val.get("port").and_then(|v| v.as_u64()).unwrap_or(0) as u16;

        match ptype {
            "socks5" => {
                let user = proxy_val.get("username").and_then(|v| v.as_str()).unwrap_or("");
                let pass = proxy_val.get("password").and_then(|v| v.as_str()).unwrap_or("");
                let auth = if !user.is_empty() { format!("{user}:{pass}@") } else { String::new() };
                let url = format!("socks5h://{auth}{server}:{port}");
                run_test(&url, name, ptype, server, port, cli.duration, cli.interval).await?;
            }
            "http" | "https" => {
                let user = proxy_val.get("username").and_then(|v| v.as_str()).unwrap_or("");
                let pass = proxy_val.get("password").and_then(|v| v.as_str()).unwrap_or("");
                let auth = if !user.is_empty() { format!("{user}:{pass}@") } else { String::new() };
                let url = format!("http://{auth}{server}:{port}");
                run_test(&url, name, ptype, server, port, cli.duration, cli.interval).await?;
            }
            _ => {
                if mihomo_bin.is_none() {
                    mihomo_bin = Some(ensure_mihomo().await?);
                }
                let bin = mihomo_bin.as_ref().unwrap();
                let config_yaml = generate_mihomo_config(proxy_val, name)?;

                eprintln!("{}", format!("啟動 mihomo 代理 {name}...").dimmed());
                let mut child = start_mihomo(bin, &config_yaml).await?;

                let local_url = format!("socks5h://127.0.0.1:{MIHOMO_PORT}");
                let result = run_test(&local_url, name, ptype, server, port, cli.duration, cli.interval).await;

                child.kill().await.ok();
                result?;
            }
        }

        println!();
    }

    println!(
        "全部完成: {}",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
    );
    println!("{}", "==========================================".bold());

    Ok(())
}
