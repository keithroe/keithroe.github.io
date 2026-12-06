use crate::show;
use crate::util;
use regex::Regex;

/*
The event-calendar page lists events as cards with no dates, and the Events
Calendar (tribe) API is empty -- the events are a custom WordPress post type,
listed (title + link only, no dates) at:
https://americafirstfield.com/wp-json/wp/v2/event?per_page=100

Each event's own page has the date as plain text in a Divi text block:

<div class="et_pb_text_inner">Foo Fighters Take Cover Tour 2027</div>
<div class="et_pb_text_inner">Sandy, UT</div>
<div class="et_pb_text_inner">America First Field</div>
...
<div class="et_pb_text_inner">August 14, 2027</div>
<div class="et_pb_text_inner">8:00 pm</div>

The numbered classes (et_pb_text_3_tb_body) are positional, so find the date by
its shape instead.

Real Salt Lake and Utah Royals games are only linked out to rsl.com, so they
aren't here.
*/

pub fn scrape() -> Vec<show::Show> {
    println!("processing america first field ...");

    let mut shows = Vec::new();

    let api_url = "https://americafirstfield.com/wp-json/wp/v2/event?per_page=100&_fields=title,link";
    let events = match util::get_json(api_url) {
        Ok(json) => json,
        Err(e) => {
            println!("\tWARNING: Failed to open '{}': {:#}", api_url, e);
            return shows;
        }
    };
    let Some(events) = events.as_array() else {
        println!("\tWARNING: unexpected response from '{}'", api_url);
        return shows;
    };

    let date_re = Regex::new(r"^[A-Z][a-z]+ [0-9]{1,2}, [0-9]{4}$").unwrap();
    let text_selector = scraper::Selector::parse("div.et_pb_text_inner").unwrap();

    for event in events {
        let (Some(title), Some(link)) = (
            event["title"]["rendered"].as_str(),
            event["link"].as_str(),
        ) else {
            continue;
        };
        // titles come back html-encoded (e.g. "&#038;")
        let artist_str = scraper::Html::parse_fragment(title)
            .root_element()
            .text()
            .collect::<String>();

        let html = match util::get_html(link) {
            Ok(html) => html,
            Err(e) => {
                println!("\tWARNING: Failed to open '{}': {:#}", link, e);
                continue;
            }
        };

        let date = html.select(&text_selector).find_map(|elmt| {
            let text = util::get_text(elmt);
            let text = text.trim();
            if !date_re.is_match(text) {
                return None;
            }
            chrono::naive::NaiveDate::parse_from_str(text, "%B %d, %Y").ok()
        });
        let Some(date) = date else {
            println!("\tWARNING: no date found on '{}'", link);
            continue;
        };

        shows.push(show::Show::new(
            date,
            artist_str,
            "america first field",
            "sandy",
            link,
        ));
    }

    println!("\tfound {} shows", shows.len());
    shows
}
