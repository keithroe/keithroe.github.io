use anyhow::{Context, Result, anyhow};
use chrono::prelude::*;
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/*
            'authority': 'www.google.com',
            'accept-language': 'en-US,en;q=0.9',
            'cache-control': 'max-age=0',
            #'cookie': 'SID=ZAjX93QUU1NMI2Ztt_dmL9YRSRW84IvHQwRrSe1lYhIZncwY4QYs0J60X1WvNumDBjmqCA.; __Secure- #..,
            'sec-ch-ua': '"Not/A)Brand";v="99", "Google Chrome";v="115", "Chromium";v="115"',
            'sec-ch-ua-arch': '"x86"',
            'sec-ch-ua-bitness': '"64"',
            'sec-ch-ua-full-version': '"115.0.5790.110"',
            'sec-ch-ua-full-version-list': '"Not/A)Brand";v="99.0.0.0", "Google Chrome";v="115.0.5790.110", "Chromium";v="115.0.5790.110"',
            'sec-ch-ua-mobile': '?0',
            'sec-ch-ua-model': '""',
            'sec-ch-ua-platform': 'Windows',
            'sec-ch-ua-platform-version': '15.0.0',
            'sec-ch-ua-wow64': '?0',
            'sec-fetch-dest': 'document',
            'sec-fetch-mode': 'navigate',
            'sec-fetch-site': 'same-origin',
            'sec-fetch-user': '?1',
            'upgrade-insecure-requests': '1',
            'user-agent': 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/115.0.0.0 Safari/537.36',
            'x-client-data': '#..',
*/
/// Set SCRAPER_DEBUG=1 to trace the fetch/browser steps on stderr.
fn dbg(msg: &str) {
    if std::env::var_os("SCRAPER_DEBUG").is_some() {
        eprintln!("[browser] {}", msg);
    }
}

/// One Chrome instance shared by every browser fetch, launched on first use.
fn browser() -> Result<&'static headless_chrome::Browser> {
    static BROWSER: OnceLock<std::result::Result<headless_chrome::Browser, String>> =
        OnceLock::new();
    BROWSER
        .get_or_init(|| {
            dbg("launching chrome ...");
            let b = headless_chrome::Browser::new(headless_chrome::LaunchOptions {
                headless: true,
                idle_browser_timeout: Duration::from_secs(600),
                // per-run profile: a Chrome left over from a crashed run can't block this one
                user_data_dir: Some(
                    std::env::temp_dir()
                        .join(format!("scraper-chrome-profile-{}", std::process::id())),
                ),
                ..Default::default()
            })
            .map_err(|e| format!("{:#}", e));
            dbg(&format!("chrome launch ok = {}", b.is_ok()));
            b
        })
        .as_ref()
        .map_err(|e| anyhow!("failed to launch Chrome: {}", e))
}

/// Plain HTTP fetch: fast, but can't run JS or pass bot challenges.
fn get_html_plain(url: &str) -> Result<scraper::html::Html> {
    let body: String = ureq::get(url)
        .header(
            "accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7"
        )
        .header(
            "user-agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/115.0.0.0 Safari/537.36"
        )
        .call()?
        .body_mut()
        .read_to_string()?;

    Ok(scraper::Html::parse_document(&body))
}

/// A tiny page mentioning vercel is Vercel's bot-challenge interstitial.
fn looks_like_challenge(body: &str) -> bool {
    body.len() < 20_000 && body.to_lowercase().contains("vercel")
}

/// Hosts where plain HTTP failed, so later requests go straight to the browser.
fn browser_hosts() -> &'static Mutex<HashSet<String>> {
    static HOSTS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    HOSTS.get_or_init(Default::default)
}

/// Fetch a page. Tries plain HTTP first (fast); if that fails or returns a bot
/// challenge, falls back to a real headless Chrome, and remembers that the host
/// needs it so later requests to the same host skip the doomed plain attempt.
pub fn get_html(url: &str) -> Result<scraper::html::Html> {
    fetch(url, None)
}

/// Like `get_html`, but the page must contain `ready_selector`: the plain
/// result is only accepted if it does, and the browser waits for it to appear.
pub fn get_html_wait(url: &str, ready_selector: &str) -> Result<scraper::html::Html> {
    fetch(url, Some(ready_selector))
}

fn fetch(url: &str, ready_selector: Option<&str>) -> Result<scraper::html::Html> {
    let host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();

    if !browser_hosts().lock().unwrap().contains(&host) {
        match get_html_plain(url) {
            Ok(html) => {
                let ok = match ready_selector {
                    Some(sel) => scraper::Selector::parse(sel)
                        .map(|sel| html.select(&sel).next().is_some())
                        .unwrap_or(false),
                    None => !looks_like_challenge(&html.html()),
                };
                if ok {
                    return Ok(html);
                }
                dbg(&format!("plain fetch of {} unusable", url));
            }
            Err(e) => dbg(&format!("plain fetch of {} failed: {:#}", url, e)),
        }
        println!("\t(using headless browser for {})", host);
        browser_hosts().lock().unwrap().insert(host);
    }
    fetch_with_browser(url, ready_selector)
}

fn fetch_with_browser(url: &str, ready_selector: Option<&str>) -> Result<scraper::html::Html> {
    const TIMEOUT: Duration = Duration::from_secs(5);
    const POLL: Duration = Duration::from_millis(500);

    dbg(&format!("GET {}", url));
    let tab = browser()?.new_tab()?;
    dbg("tab opened");
    tab.set_default_timeout(TIMEOUT);
    let result = (|| -> Result<String> {
        tab.navigate_to(url)?;
        dbg("navigate_to returned");
        tab.wait_until_navigated()?;
        dbg("wait_until_navigated returned");

        if let Some(selector) = ready_selector {
            tab.wait_for_element(selector)?;
            return Ok(tab.get_content()?);
        }

        // No known marker: poll until the content stops changing and doesn't
        // look like Vercel's challenge interstitial (a tiny page mentioning
        // vercel, which then reloads into the real page).
        let start = Instant::now();
        let mut last = tab.get_content()?;
        loop {
            std::thread::sleep(POLL);
            let current = tab.get_content()?;
            let challenge = looks_like_challenge(&current);
            if current == last && !challenge {
                return Ok(current);
            }
            if start.elapsed() > TIMEOUT * 3 {
                // Busy pages (carousels, timers, widgets) may never stop changing;
                // that's fine as long as it isn't a stuck challenge page.
                if challenge {
                    return Err(anyhow!("stuck on what looks like a bot challenge page"));
                }
                return Ok(current);
            }
            last = current;
        }
    })();
    dbg(&format!("fetch done, ok = {}", result.is_ok()));
    let _ = tab.close(true);
    dbg("tab closed");

    Ok(scraper::Html::parse_document(&result?))
}

/// Plain HTTP JSON fetch: fast, but blocked by sites that reject script clients.
fn get_json_plain(url: &str) -> Result<serde_json::Value> {
    let body: String = ureq::get(url)
        .header("accept", "application/json,text/plain,*/*;q=0.8")
        .header(
            "user-agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/115.0.0.0 Safari/537.36"
        )
        .call()?
        .body_mut()
        .read_to_string()?;

    Ok(serde_json::from_str(&body)?)
}

/// Fetch JSON. Tries plain HTTP first; if that fails, falls back to headless
/// Chrome (which renders a JSON response inside a <pre>) and remembers the host.
pub fn get_json(url: &str) -> Result<serde_json::Value> {
    let host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();

    if !browser_hosts().lock().unwrap().contains(&host) {
        match get_json_plain(url) {
            Ok(json) => return Ok(json),
            Err(e) => dbg(&format!("plain json fetch of {} failed: {:#}", url, e)),
        }
        println!("\t(using headless browser for {})", host);
        browser_hosts().lock().unwrap().insert(host);
    }

    let html = fetch_with_browser(url, Some("pre"))?;
    let pre = select_single(html.root_element(), "pre")?;
    Ok(serde_json::from_str(&get_text(pre))?)
}

pub fn month_int_from_str(month_str: &str) -> Result<u32> {
    let month_str = month_str.to_lowercase();
    if month_str.starts_with("ja") {
        Ok(1)
    } else if month_str.starts_with("f") {
        Ok(2)
    } else if month_str.starts_with("mar") {
        Ok(3)
    } else if month_str.starts_with("ap") {
        Ok(4)
    } else if month_str.starts_with("may") {
        Ok(5)
    } else if month_str.starts_with("jun") {
        Ok(6)
    } else if month_str.starts_with("jul") {
        Ok(7)
    } else if month_str.starts_with("au") {
        Ok(8)
    } else if month_str.starts_with("s") {
        Ok(9)
    } else if month_str.starts_with("o") {
        Ok(10)
    } else if month_str.starts_with("n") {
        Ok(11)
    } else if month_str.starts_with("d") {
        Ok(12)
    } else {
        Err(anyhow!(
            "month_int_from_str given invalid string '{}'",
            month_str
        ))
    }
}

pub fn create_date(day: u32, month: u32) -> Result<chrono::NaiveDate> {
    let today = chrono::Local::now().naive_local().date();
    let mut date = NaiveDate::from_ymd_opt(today.year(), month, day)
        .context(format!("failed to create date from {}, {}", day, month))?;
    if date < today {
        date = date
            .checked_add_months(chrono::Months::new(12))
            .context("Failed to add year to date")?;
    }
    Ok(date)
}

pub fn select_single<'a>(
    elmt: scraper::ElementRef<'a>,
    tag: &str,
) -> Result<scraper::ElementRef<'a>> {
    let selector = scraper::Selector::parse(tag).unwrap();
    let child_elmt = elmt
        .select(&selector)
        .next()
        .context("No elements selected")?;
    Ok(child_elmt)
}

pub fn get_text<'a>(elmt: scraper::ElementRef<'a>) -> String {
    elmt.text().collect::<Vec<_>>().join(" ").trim().to_string()
}
