//! The film list index and its refresh (wiremock serves the packed sample; no
//! database needed).

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use reqwest::Url;
use tivio::mediathek::index::{
    MediathekIndexCache, RefreshTimes, run_refresh_loop, run_refresh_loop_with,
};
use wiremock::matchers::{header_exists, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SAMPLE: &str = include_str!("fixtures/mediathek/filmliste-sample.json");
const LAST_MODIFIED: &str = "Sun, 13 Dec 2026 20:11:00 GMT";

fn pack(text: &str) -> Vec<u8> {
    let mut packed = Vec::new();
    let mut enc = liblzma::write::XzEncoder::new(&mut packed, 1);
    enc.write_all(text.as_bytes()).unwrap();
    enc.finish().unwrap();
    packed
}

fn list_url(server: &MockServer) -> Url {
    format!("{}/Filmliste-akt.xz", server.uri())
        .parse()
        .unwrap()
}

fn ok(body: Vec<u8>) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("Last-Modified", LAST_MODIFIED)
        .set_body_bytes(body)
}

/// Serves `body` once (200), for the first refresh of a test.
async fn serve_once(server: &MockServer, body: Vec<u8>) {
    Mock::given(method("GET"))
        .and(path("/Filmliste-akt.xz"))
        .respond_with(ok(body))
        .up_to_n_times(1)
        .mount(server)
        .await;
}

async fn loaded(server: &MockServer) -> MediathekIndexCache {
    serve_once(server, pack(SAMPLE)).await;
    let cache = MediathekIndexCache::default();
    cache
        .refresh(&reqwest::Client::new(), &list_url(server))
        .await
        .expect("erster Abruf");
    cache
}

#[tokio::test]
async fn first_refresh_builds_the_index() {
    let server = MockServer::start().await;
    let cache = MediathekIndexCache::default();
    assert!(cache.current().is_none());
    assert_eq!(cache.status().entries, 0);

    serve_once(&server, pack(SAMPLE)).await;
    cache
        .refresh(&reqwest::Client::new(), &list_url(&server))
        .await
        .unwrap();

    let index = cache.current().expect("Index");
    assert_eq!(index.len(), 37);
    let status = cache.status();
    assert_eq!(status.entries, 37);
    assert_eq!(status.list_created.as_deref(), Some("13.12.2026, 21:11"));
    assert!(status.loaded_at.is_some());
    assert_eq!(status.last_error, None);

    // The lookups find entries by title key and topic key.
    let eight: Vec<_> = index.by_title("8 mile").collect();
    assert_eq!(eight.len(), 1);
    assert_eq!(eight[0].title, "8 Mile - Spielfilm, USA 2002");
    assert!(index.by_topic("tatort").count() >= 2);
    assert_eq!(index.by_title("gibt es nicht").count(), 0);
}

#[tokio::test]
async fn not_modified_keeps_the_index_and_confirms_loaded_at() {
    let server = MockServer::start().await;
    let cache = loaded(&server).await;
    let before = cache.current().unwrap();
    let loaded_before = cache.status().loaded_at.unwrap();

    Mock::given(method("GET"))
        .and(header_exists("If-Modified-Since"))
        .respond_with(ResponseTemplate::new(304))
        .expect(1)
        .mount(&server)
        .await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    cache
        .refresh(&reqwest::Client::new(), &list_url(&server))
        .await
        .unwrap();

    assert!(Arc::ptr_eq(&before, &cache.current().unwrap()));
    assert!(cache.status().loaded_at.unwrap() > loaded_before);
    assert_eq!(cache.status().last_error, None);
}

/// Refreshes `cache` against an answer that must fail; the old index stays.
async fn failing_refresh_keeps_index(cache: &MediathekIndexCache, server: &MockServer) -> String {
    let before = cache.current().unwrap();
    let err = cache
        .refresh(&reqwest::Client::new(), &list_url(server))
        .await
        .expect_err("Abruf muss scheitern");
    assert!(
        Arc::ptr_eq(&before, &cache.current().unwrap()),
        "alter Index bleibt"
    );
    assert_eq!(cache.status().entries, 37);
    let last = cache.status().last_error.expect("last_error gesetzt");
    assert!(
        !last.contains("127.0.0.1") && !last.contains("Filmliste-akt"),
        "keine URL-Details: {last}"
    );
    assert!(!err.to_string().is_empty());
    last
}

async fn replace_answer(server: &MockServer, response: ResponseTemplate) {
    server.reset().await;
    Mock::given(method("GET"))
        .respond_with(response)
        .mount(server)
        .await;
}

#[tokio::test]
async fn server_error_keeps_the_old_index() {
    let server = MockServer::start().await;
    let cache = loaded(&server).await;
    replace_answer(&server, ResponseTemplate::new(500)).await;
    failing_refresh_keeps_index(&cache, &server).await;
}

#[tokio::test]
async fn truncated_xz_keeps_the_old_index() {
    let server = MockServer::start().await;
    let cache = loaded(&server).await;
    let packed = pack(SAMPLE);
    replace_answer(&server, ok(packed[..packed.len() / 2].to_vec())).await;
    failing_refresh_keeps_index(&cache, &server).await;
}

#[tokio::test]
async fn invalid_json_on_line_30_keeps_the_old_index() {
    let server = MockServer::start().await;
    let cache = loaded(&server).await;
    let broken: Vec<&str> = SAMPLE
        .lines()
        .enumerate()
        .map(|(i, l)| if i == 29 { ",\"X\":[\"kaputt" } else { l })
        .collect();
    replace_answer(&server, ok(pack(&broken.join("\n")))).await;
    failing_refresh_keeps_index(&cache, &server).await;
}

#[tokio::test]
async fn a_good_refresh_clears_last_error() {
    let server = MockServer::start().await;
    let cache = loaded(&server).await;
    replace_answer(&server, ResponseTemplate::new(500)).await;
    failing_refresh_keeps_index(&cache, &server).await;
    replace_answer(&server, ok(pack(SAMPLE))).await;
    cache
        .refresh(&reqwest::Client::new(), &list_url(&server))
        .await
        .unwrap();
    assert_eq!(cache.status().last_error, None);
}

#[tokio::test]
async fn current_never_blocks_nor_goes_empty_during_a_refresh() {
    let server = MockServer::start().await;
    let cache = Arc::new(loaded(&server).await);
    let old = cache.current().unwrap();

    replace_answer(
        &server,
        ok(pack(SAMPLE)).set_delay(Duration::from_millis(400)),
    )
    .await;
    let done = Arc::new(AtomicBool::new(false));
    let (polls, saw_new) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicBool::new(false)),
    );
    let poller = {
        let (cache, done, polls, saw_new, old) = (
            cache.clone(),
            done.clone(),
            polls.clone(),
            saw_new.clone(),
            old.clone(),
        );
        tokio::spawn(async move {
            while !done.load(Ordering::SeqCst) {
                let now = cache.current().expect("nie leer");
                assert_eq!(now.len(), 37);
                if !Arc::ptr_eq(&now, &old) {
                    saw_new.store(true, Ordering::SeqCst);
                }
                polls.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
    };
    cache
        .refresh(&reqwest::Client::new(), &list_url(&server))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    done.store(true, Ordering::SeqCst);
    poller.await.unwrap();

    assert!(polls.load(Ordering::SeqCst) > 10, "Abfragen liefen mit");
    assert!(saw_new.load(Ordering::SeqCst), "danach der neue Index");
    assert!(!Arc::ptr_eq(&old, &cache.current().unwrap()));
}

fn predicate(
    flag: Arc<AtomicBool>,
) -> impl Fn() -> futures_util::future::BoxFuture<'static, bool> + Send + 'static {
    move || {
        let flag = flag.clone();
        Box::pin(async move { flag.load(Ordering::SeqCst) })
    }
}

#[tokio::test]
async fn loop_downloads_nothing_without_a_source_until_woken_with_one() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ok(pack(SAMPLE)))
        .mount(&server)
        .await;
    let cache = Arc::new(MediathekIndexCache::default());
    let has_source = Arc::new(AtomicBool::new(false));
    let task = tokio::spawn(run_refresh_loop(
        cache.clone(),
        reqwest::Client::new(),
        list_url(&server),
        predicate(has_source.clone()),
    ));

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(server.received_requests().await.unwrap().is_empty());
    assert!(cache.current().is_none());

    // Task 6 creates a source and wakes the loop.
    has_source.store(true, Ordering::SeqCst);
    cache.wake();
    for _ in 0..100 {
        if cache.current().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(cache.current().expect("Index nach wake").len(), 37);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    task.abort();
}

#[tokio::test]
async fn loop_loads_at_start_when_a_source_exists() {
    let server = MockServer::start().await;
    serve_once(&server, pack(SAMPLE)).await;
    let cache = Arc::new(MediathekIndexCache::default());
    let task = tokio::spawn(run_refresh_loop(
        cache.clone(),
        reqwest::Client::new(),
        list_url(&server),
        predicate(Arc::new(AtomicBool::new(true))),
    ));
    for _ in 0..100 {
        if cache.current().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(cache.current().expect("Index").len(), 37);
    task.abort();
}

/// Waits up to 5 s for `done`.
async fn eventually(done: impl Fn() -> bool) -> bool {
    for _ in 0..100 {
        if done() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    done()
}

async fn list_requests(server: &MockServer) -> usize {
    server.received_requests().await.unwrap().len()
}

/// A failed first load is retried after the short waits (here 100 ms,
/// 200 ms, then 200 ms again), not only after `every`.
#[tokio::test]
async fn failed_first_load_is_retried_with_backoff() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(3)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ok(pack(SAMPLE)))
        .mount(&server)
        .await;
    let cache = Arc::new(MediathekIndexCache::default());
    let task = tokio::spawn(run_refresh_loop_with(
        cache.clone(),
        reqwest::Client::new(),
        list_url(&server),
        predicate(Arc::new(AtomicBool::new(true))),
        RefreshTimes {
            every: Duration::from_secs(3600),
            retries: vec![Duration::from_millis(100), Duration::from_millis(200)],
        },
    ));
    assert!(eventually(|| cache.current().is_some()).await, "Index");
    assert_eq!(list_requests(&server).await, 4);
    task.abort();
}

/// Once an index exists, a failed refresh waits the full `every` again.
#[tokio::test]
async fn failed_refresh_with_an_index_waits_the_full_time() {
    let server = MockServer::start().await;
    serve_once(&server, pack(SAMPLE)).await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let cache = Arc::new(MediathekIndexCache::default());
    let task = tokio::spawn(run_refresh_loop_with(
        cache.clone(),
        reqwest::Client::new(),
        list_url(&server),
        predicate(Arc::new(AtomicBool::new(true))),
        RefreshTimes {
            every: Duration::from_millis(400),
            retries: vec![Duration::from_millis(50)],
        },
    ));
    assert!(eventually(|| cache.current().is_some()).await, "Index");
    // First refresh fails at about 400 ms, the next at 800 ms: with the
    // 50 ms retries there would be many more.
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let n = list_requests(&server).await;
    assert!((2..=4).contains(&n), "{n}");
    assert!(cache.current().is_some());
    task.abort();
}

/// The source deleted (and the loop woken): the index is dropped.
#[tokio::test]
async fn index_is_dropped_when_the_source_is_gone() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ok(pack(SAMPLE)))
        .mount(&server)
        .await;
    let cache = Arc::new(MediathekIndexCache::default());
    let has_source = Arc::new(AtomicBool::new(true));
    let task = tokio::spawn(run_refresh_loop(
        cache.clone(),
        reqwest::Client::new(),
        list_url(&server),
        predicate(has_source.clone()),
    ));
    assert!(eventually(|| cache.current().is_some()).await, "Index");
    has_source.store(false, Ordering::SeqCst);
    cache.wake();
    assert!(eventually(|| cache.current().is_none()).await, "verworfen");
    assert_eq!(cache.status().entries, 0);
    assert_eq!(list_requests(&server).await, 1);
    task.abort();
}

#[test]
fn index_returns_every_entry_unchanged() {
    use tivio::mediathek::filmliste::read_filmliste;
    use tivio::mediathek::index::MediathekIndex;

    let mut originals = Vec::new();
    read_filmliste(SAMPLE.as_bytes(), |e| originals.push(e)).unwrap();
    let index = MediathekIndex::new(originals.clone());
    assert_eq!(index.len(), originals.len());
    assert!(originals.iter().any(|e| e.url_hd.is_some()));
    assert!(originals.iter().any(|e| e.url_low.is_none()));
    for e in &originals {
        let want = format!("{e:?}");
        let by_title = index
            .by_title(&e.key_title)
            .any(|x| format!("{x:?}") == want);
        let by_topic = index
            .by_topic(&e.key_topic)
            .any(|x| format!("{x:?}") == want);
        assert!(by_title && by_topic, "{want}");
    }
}

#[test]
fn by_series_finds_topics_with_a_suffix() {
    use tivio::mediathek::filmliste::read_filmliste;
    use tivio::mediathek::index::MediathekIndex;

    let mut entries = Vec::new();
    read_filmliste(SAMPLE.as_bytes(), |e| entries.push(e)).unwrap();
    let index = MediathekIndex::new(entries);

    let found: Vec<_> = index.by_series("tatort").collect();
    let exact = |title: &str| {
        found
            .iter()
            .find(|(e, _)| e.title == title)
            .map(|&(_, x)| x)
    };
    assert_eq!(exact("Dann sind wir Helden"), Some(true));
    assert_eq!(exact("Tatort: Dann sind wir Helden"), Some(false));
    assert_eq!(exact("Die Spur der Folter"), Some(false));
    assert_eq!(exact("Servus Moritz und Bibi"), None);
    assert!(found.iter().all(|(e, x)| (e.key_topic == "tatort") == *x));
    // Every entry once.
    let mut urls: Vec<_> = found.iter().map(|(e, _)| &e.url).collect();
    urls.sort();
    urls.dedup();
    assert_eq!(urls.len(), found.len());
    assert_eq!(
        found.iter().filter(|(_, x)| *x).count(),
        index.by_topic("tatort").count()
    );

    let cops: Vec<_> = index.by_series("die rosenheim cops").collect();
    assert_eq!(cops.len(), 1);
    assert!(!cops[0].1);
    assert_eq!(cops[0].0.aired, Some(jiff::civil::date(2026, 12, 29)));
    // Only whole words.
    assert_eq!(index.by_series("tator").count(), 0);
    assert_eq!(index.by_series("").count(), 0);
}
