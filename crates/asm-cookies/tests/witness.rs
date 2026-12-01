use std::collections::BTreeSet;
use std::process::Command;
use std::time::SystemTime;

use asm_cookies::{
    DOMAIN, EXPIRED, ORIGIN, PARTITIONED, PARTITION_SITE, PATH_COOKIE, SECURE, SECURE_ORIGIN, SESSION, Relay, cookie_line,
    document_pairs, fetch, frozen_browser_cookies, scratch, set_cookie_lines, store_config,
};
use cookies::CookieJar;
use profile_cookies::{ChromeTime, PartitionKey, SourceType};

fn names(cookies: &[profile_cookies::CanonicalCookie]) -> BTreeSet<String> {
    cookies.iter().map(|cookie| cookie.name.clone()).collect()
}

fn names_of(lines: &[String]) -> BTreeSet<String> {
    lines.iter().map(|line| line.split(' ').next().expect("a name field").trim_start_matches("name=").to_string()).collect()
}

#[test]
fn reopening_a_profile_preserves_its_cookie_storage_configuration() {
    use profile_cookies::{CookieStore, SessionCookies, StoreConfig};

    let directory = scratch("plaintext-profile");
    let config = StoreConfig::new(SessionCookies::Discard, None);
    let mut jar = CookieJar::open(&directory, config.clone()).unwrap();
    jar.set(ORIGIN, "first=one; Max-Age=600", SourceType::Http, None).unwrap();
    assert_eq!(jar.reopen(), 1);
    jar.set(ORIGIN, "second=two; Max-Age=600", SourceType::Http, None).unwrap();
    drop(jar);

    let mut store = CookieStore::open(&directory.join("Cookies"), config).unwrap();
    let loaded = store.load().unwrap();
    assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
    assert_eq!(names(&loaded.cookies), BTreeSet::from(["first".into(), "second".into()]));
    store.close().unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn the_cookie_path_runs_from_a_response_through_reopen_and_the_frozen_browser() {
    let relay = Relay::start();
    let fetched = fetch(relay.address(), ORIGIN, "");
    assert_eq!(fetched.status, 200, "the scripted peer answers the response that sets cookies");
    assert!(fetched.body.is_empty(), "the response body is empty");
    let lines = set_cookie_lines(&fetched);
    assert_eq!(lines.len(), 4, "the response carries four Set-Cookie headers");

    let root = scratch("witness");
    let now = ChromeTime::from_system_time(SystemTime::now()).windows_epoch_micros();
    let now = now - now % 1_000_000;
    let mut jar = CookieJar::open_at(&root.join("Default"), now, store_config()).expect("the candidate jar opens");

    for line in &lines {
        let line = std::str::from_utf8(line).expect("a UTF-8 Set-Cookie line");
        jar.set(ORIGIN, line, SourceType::Http, None).expect("the response line parses");
    }
    let after_response = names(&jar.cookies());
    assert_eq!(
        after_response,
        BTreeSet::from([SESSION.to_string(), PATH_COOKIE.to_string(), DOMAIN.to_string()]),
        "the jar stores the response cookies and rejects the Secure cookie set over http"
    );

    jar.set(SECURE_ORIGIN, &format!("{SECURE}=delta; Path=/; Secure; SameSite=Lax; Max-Age=86400"), SourceType::Http, None)
        .expect("the secure cookie parses");
    let partition = PartitionKey { top_level_site: PARTITION_SITE.to_string(), has_cross_site_ancestor: true };
    jar.set(
        SECURE_ORIGIN,
        &format!("{PARTITIONED}=epsilon; Path=/; Secure; SameSite=None; Partitioned; Max-Age=86400"),
        SourceType::Http,
        Some(partition.clone()),
    )
    .expect("the partitioned cookie parses");
    jar.set(ORIGIN, &format!("{EXPIRED}=zeta; Path=/; SameSite=Lax; Max-Age=1"), SourceType::Http, None)
        .expect("the short-lived cookie parses");
    jar.advance(2_000_000);

    let http_app = jar.cookie_header("http://profile.test/app/page");
    assert_eq!(
        http_app,
        format!("{PATH_COOKIE}=beta; {SESSION}=alpha; {DOMAIN}=gamma"),
        "a plain http request sends the matching path, session and domain cookies in CookieMonster order"
    );
    let http_root = jar.cookie_header("http://profile.test/");
    assert_eq!(http_root, format!("{SESSION}=alpha; {DOMAIN}=gamma"), "the http root omits the /app cookie");
    let https_app = jar.cookie_header("https://profile.test/app/page");
    assert_eq!(
        https_app,
        format!("{PATH_COOKIE}=beta; {SESSION}=alpha; {DOMAIN}=gamma; {SECURE}=delta"),
        "the secure cookie joins only the secure request"
    );
    let document = jar.document_cookie("https://profile.test/");
    assert_eq!(document, format!("{DOMAIN}=gamma; {SECURE}=delta"), "document.cookie hides HttpOnly, partitioned and expired cookies");
    let partitioned = jar.cookie_header_for_partition("https://profile.test/", &partition);
    assert_eq!(
        partitioned,
        format!("{SESSION}=alpha; {DOMAIN}=gamma; {SECURE}=delta; {PARTITIONED}=epsilon"),
        "a partitioned request adds only its partition's cookie"
    );
    assert!(!names(&jar.cookies()).contains(EXPIRED), "the expired cookie is gone from the jar");

    let second = fetch(relay.address(), "http://profile.test/app/page", &http_app);
    assert_eq!(second.status, 204, "the second request reaches the peer");
    let requests = relay.finish();
    assert_eq!(requests.len(), 2, "the client opened one connection per request");
    let head = String::from_utf8_lossy(&requests[1]);
    let sent = head
        .lines()
        .find_map(|line| line.strip_prefix("Cookie: "))
        .expect("the second request carries a Cookie header");
    assert_eq!(sent, http_app, "the accepted client sends exactly the jar's Cookie line");

    let before: Vec<String> = jar.cookies().iter().map(cookie_line).collect();
    drop(jar);
    let mut reopened = CookieJar::open_at(&root.join("Default"), now, store_config()).expect("the candidate reopens the profile");
    let after: Vec<String> = reopened.cookies().iter().map(cookie_line).collect();
    assert_eq!(after.len(), 4, "the persistent cookies reload through profile-cookies");
    assert_eq!(
        names_of(&after),
        BTreeSet::from([PATH_COOKIE.to_string(), DOMAIN.to_string(), SECURE.to_string(), PARTITIONED.to_string()]),
        "the session and expired cookies do not survive the reopen"
    );
    assert!(before.len() == 5, "the open jar still holds the session cookie before it closes");
    assert_eq!(
        reopened.cookie_header("https://profile.test/app/page"),
        format!("{PATH_COOKIE}=beta; {DOMAIN}=gamma; {SECURE}=delta"),
        "the reopened jar selects the persisted cookies"
    );

    let browser_root = scratch("browser");
    let browser_profile = browser_root.join("profile");
    let copied = Command::new("cp").arg("-a").arg(&root).arg(&browser_profile).status().expect("cp starts");
    assert!(copied.success(), "the candidate profile copies for the browser");
    let observed = frozen_browser_cookies(&browser_profile);
    let mut observed_cookies = observed.cookies.clone();
    observed_cookies.sort();
    let mut expected = after.clone();
    expected.sort();
    assert_eq!(observed_cookies, expected, "the frozen browser observes every persistent candidate cookie");
    assert!(
        observed.cookies.iter().any(|line| line.contains(&format!("name={PARTITIONED} ")) && line.contains("partition=https://top.test,1")),
        "the frozen browser sees the partitioned cookie under its partition key"
    );
    assert_eq!(
        document_pairs(&observed.document),
        document_pairs(&reopened.document_cookie("https://profile.test/")),
        "the frozen browser's document.cookie matches the candidate's selection"
    );
    assert!(!observed.document.contains(SESSION), "the frozen browser's document.cookie hides the HttpOnly cookie");
}
