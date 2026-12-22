use llmkit::sse::{Feed, SseEvent};

#[test]
fn reads_events_however_the_network_cuts_them() {
    let cases = [
        ("named", "event: a\ndata: 1\n\n", vec![("a", "1")]),
        (
            "several",
            "data: 1\n\ndata: 2\n\n",
            vec![("", "1"), ("", "2")],
        ),
        (
            "comments",
            ": keep-alive\n\ndata: 1\n: more\n\n",
            vec![("", "1")],
        ),
        (
            "data over lines",
            "data: a\ndata:  b\ndata\n\n",
            vec![("", "a\n b\n")],
        ),
        (
            "CRLF",
            "event: a\r\ndata: 1\r\n\r\ndata: 2\r\n\r\n",
            vec![("a", "1"), ("", "2")],
        ),
        (
            "CR alone",
            "data: 1\r\rdata: 2\r\r",
            vec![("", "1"), ("", "2")],
        ),
        (
            "no blank line at the end",
            "data: 1\n\ndata: 2",
            vec![("", "1"), ("", "2")],
        ),
        (
            "the name of an empty event",
            "event: a\n\ndata: 1\n\n",
            vec![("", "1")],
        ),
        (
            "other fields",
            "id: 7\nretry: 10\ndata:1\n\n",
            vec![("", "1")],
        ),
        ("a byte order mark", "\u{feff}data: 1\n\n", vec![("", "1")]),
        ("wide characters", "data: 看图🙂\n\n", vec![("", "看图🙂")]),
        ("nothing", "", vec![]),
    ];
    for (label, body, expected) in cases {
        let expected: Vec<SseEvent> = expected
            .into_iter()
            .map(|(name, data)| SseEvent {
                name: name.to_owned(),
                data: data.to_owned(),
            })
            .collect();
        for size in 1..=body.len().max(1) {
            let mut feed = Feed::default();
            let mut found: Vec<SseEvent> = body
                .as_bytes()
                .chunks(size)
                .flat_map(|bytes| feed.push(bytes))
                .collect();
            found.extend(feed.finish());
            assert_eq!(found, expected, "{label}, {size} bytes at a time");
        }
    }
}
