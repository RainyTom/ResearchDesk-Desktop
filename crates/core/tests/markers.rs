use rd_core::*;

#[test]
fn refuses_paths_before_encoding_and_accepts_qualified_citation_keys() {
    let sha = Revision::of(b"source");
    for value in [r"C:\Users\private\hidden.md", r"\\share\secret.md", "../a"] {
        let a = PortableAnchor::Text {
            name: value.into(),
            sha,
            lines: LineSpan { start: 1, end: 2 },
        };
        assert!(try_encode_marker(&a).is_err());
        let b = PortableAnchor::Pdf {
            key: value.into(),
            sha,
            page: 1,
            boxes: vec![Rect10000([1, 2, 3, 4])],
        };
        assert!(try_encode_marker(&b).is_err());
    }
    let key = PortableAnchor::Pdf {
        key: "Smith:2020".to_owned(),
        sha,
        page: 1,
        boxes: vec![Rect10000([1, 2, 3, 4])],
    };
    assert_eq!(
        parse_marker(&try_encode_marker(&key).unwrap()).unwrap(),
        key
    );
    assert!(serde_json::from_str::<Rect10000>("[1,5,10001,99]").is_err());
    assert!(serde_json::from_str::<LineSpan>(r#"{"start":4,"end":2}"#).is_err());
    let bad = serde_json::json!({"Pdf":{"sha":sha,"page":0,"boxes":[[1,2,3,4]]}});
    assert!(serde_json::from_value::<Source>(bad).is_err());
}

#[test]
fn portable_evidence_is_stable_and_does_not_embed_private_paths() {
    let sha = Revision::of(b"abc");
    assert_eq!(
        sha.to_string(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let a = PortableAnchor::Pdf {
        key: "HNSW2018_a1b2c3d4".into(),
        sha,
        page: 3,
        boxes: vec![
            Rect10000([100, 200, 400, 350]),
            Rect10000([100, 360, 390, 480]),
        ],
    };
    let expected = format!(
        "<!-- rd:v1 pdf key=HNSW2018_a1b2c3d4 sha={sha} page=3 boxes=100,200,400,350;100,360,390,480 -->"
    );
    assert_eq!(encode_marker(&a), expected);
    assert_eq!(parse_marker(&expected).unwrap(), a);
    for wrong in [
        "page=0",
        "page=5 page=9",
        "page=-1",
        "page=",
        "page=3 shell=x",
    ] {
        assert!(parse_marker(&expected.replace("page=3", wrong)).is_err());
    }
    assert!(parse_marker(&expected.replace("400,350", "20,350")).is_err());
    let b = PortableAnchor::Text {
        name: "图--索引 20%.md".into(),
        sha,
        lines: LineSpan { start: 1, end: 8 },
    };
    let encoded = encode_marker(&b);
    assert!(!encoded[4..encoded.len() - 3].contains("--"));
    assert_eq!(parse_marker(&encoded).unwrap(), b);
    let c = PortableAnchor::Run {
        id: RunId::new(),
        sha,
        stream: Stream::Artifact(RelPath::new("数据/结果.csv").unwrap()),
        lines: LineSpan { start: 2, end: 3 },
    };
    assert_eq!(parse_marker(&encode_marker(&c)).unwrap(), c);
}

#[test]
fn untrusted_paths_stay_relative_even_after_deserialization() {
    for bad in [
        "",
        "../a",
        "a/../b",
        "C:\\foo",
        "a:b",
        "\\\\srv\\x",
        ".git/HEAD",
        "a./x",
        "aux.txt",
        "COM1.c",
        "NUL ",
        "foo/CON.in",
        "a//b",
        "A\0.md",
    ] {
        assert!(RelPath::new(bad).is_err(), "{bad}");
        assert!(serde_json::from_str::<RelPath>(&serde_json::to_string(bad).unwrap()).is_err());
    }
    let doc = Document {
        file: FileRef {
            root: RootId::new(),
            path: RelPath::new("论文写作/研究 A.md").unwrap(),
        },
        text: String::new(),
        bom: true,
        crlf: true,
        revision: None,
    };
    assert_eq!(doc.change("中\r\n文\n").after, "\u{feff}中\r\n文\r\n");
}
