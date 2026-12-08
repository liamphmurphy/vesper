//! Byte vectors produced by the Go package (`server/internal/guestproto`,
//! Go encoding/json) on 2026-12-08. Each test checks that Rust encodes the
//! same bytes and decodes Go's.

// Test helpers outside #[test] fns (fake guest, fixtures) assert by panicking too;
// clippy's allow-*-in-tests only covers the #[test] fns themselves.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use bytes::Bytes;
use vesper_guest_proto::*;

const REQ_STAT: &str = "0100000007000000407b226f70223a2273746174222c226964223a372c2276223a7b2270617468223a222f775c7530303363735c75303033655c7530303236785c7532303238227d7d";
const REQ_PING: &str = "0100000001000000147b226f70223a2270696e67222c226964223a317d";
const REQ_NIX: &str = "0100000001000000277b226f70223a2273746172745f6e69785f6461656d6f6e222c226964223a312c2276223a7b7d7d";
const RESP_PING: &str = "0200000001000000367b226964223a312c2276223a7b2276657273696f6e223a227631222c22626f6f745f74696d655f6e73223a3132333435363738397d7d";
const RESP_ERR: &str = "0200000001000000157b226964223a312c22657272223a22626f6f6d227d";
const EXEC_FULL: &str = "7b2261726776223a5b227368222c222d63222c226563686f205c753030336368695c7530303365205c75303032365c753030323620657869742033225d2c22656e76223a7b2241223a22785c753030323679222c224d223a22222c225a4544223a2231227d2c22646972223a222f776f726b7370616365222c22756964223a313030302c22676964223a3130302c2266696c6573223a5b7b2270617468223a222f746d702f61222c2264617461223a22414145432f773d3d222c226d6f6465223a3432302c22756964223a312c22676964223a327d2c7b2270617468223a222f746d702f62222c2264617461223a22227d5d2c22747479223a747275652c22726f7773223a34382c22636f6c73223a3133322c226d656d6f72795f6c696d69745f6279746573223a313037333734313832342c22706964735f6c696d6974223a3531322c226367726f75705f6e616d65223a227475726e2d31227d";
const EXEC_MIN: &str = "7b2261726776223a5b2274727565225d2c22756964223a302c22676964223a307d";
const EXEC_EXIT: &str = "7b22636f6465223a3133372c226f6f6d5f6b696c6c6564223a747275652c226572726f72223a226b696c6c6564227d";
const RESIZE: &str = "00300084";
const SIGNAL: &str = "0000000f";
const EGRESS: &str = "c612000501bb";
const DNS: &str = "0006123401000001";
const PLAYGROUND: &str = "0bb8";
const MAC_MANIFEST: &str = "000000407b22726f6f74223a22617070222c2266696c6573223a5b7b2270223a22612f622e7377696674222c2273223a31302c226d223a3432302c2274223a39397d5d7d";
const MAC_EXEC: &str =
    "7b2261726776223a5b226d616b65225d2c22656e76223a7b2241223a2231222c2242223a2232227d7d";
const STDOUT: &str = "0c0000002a0000000b68656c6c6f20776f726c64";

fn unhex(s: &str) -> Vec<u8> {
    hex::decode(s).unwrap()
}

fn full_exec_req() -> ExecReq {
    ExecReq {
        argv: vec!["sh".into(), "-c".into(), "echo <hi> && exit 3".into()],
        env: BTreeMap::from([
            ("ZED".into(), "1".into()),
            ("A".into(), "x&y".into()),
            ("M".into(), String::new()),
        ]),
        dir: "/workspace".into(),
        uid: 1000,
        gid: 100,
        files: vec![
            FileWrite {
                path: "/tmp/a".into(),
                data: vec![0, 1, 2, 0xff],
                mode: 0o644,
                uid: 1,
                gid: 2,
            },
            FileWrite {
                path: "/tmp/b".into(),
                ..Default::default()
            },
        ],
        tty: true,
        rows: 48,
        cols: 132,
        memory_limit_bytes: 1 << 30,
        pids_limit: 512,
        cgroup_name: "turn-1".into(),
    }
}

#[tokio::test]
async fn request_frames() {
    // HTML characters and U+2028 exercise Go's string escaping.
    let stat = StatReq {
        path: "/w<s>&x\u{2028}".into(),
    };
    let mut buf = Vec::new();
    write_request(&mut buf, 7, OP_STAT, Some(&stat))
        .await
        .unwrap();
    assert_eq!(hex::encode(&buf), REQ_STAT);

    let f = read_frame(&mut unhex(REQ_STAT).as_slice()).await.unwrap();
    assert_eq!((f.frame_type, f.id), (FRAME_REQ, 7));
    let req: Request = serde_json::from_slice(&f.data).unwrap();
    assert_eq!((req.op.as_str(), req.id), (OP_STAT, 7));
    let got: StatReq = serde_json::from_str(req.v.unwrap().get()).unwrap();
    assert_eq!(got, stat);

    let mut buf = Vec::new();
    write_request(&mut buf, 1, OP_PING, None::<&()>)
        .await
        .unwrap();
    assert_eq!(hex::encode(&buf), REQ_PING);

    let mut buf = Vec::new();
    write_request(&mut buf, 1, OP_START_NIX_DAEMON, Some(&Empty {}))
        .await
        .unwrap();
    assert_eq!(hex::encode(&buf), REQ_NIX);
}

#[tokio::test]
async fn response_frames() {
    let ping = PingResp {
        version: "v1".into(),
        boot_time_ns: 123_456_789,
    };
    let mut buf = Vec::new();
    write_response(&mut buf, 1, Some(&ping)).await.unwrap();
    assert_eq!(hex::encode(&buf), RESP_PING);
    let got: PingResp = read_response(&mut unhex(RESP_PING).as_slice())
        .await
        .unwrap();
    assert_eq!(got, ping);

    let mut buf = Vec::new();
    write_error_response(&mut buf, 1, "boom").await.unwrap();
    assert_eq!(hex::encode(&buf), RESP_ERR);
    let err = read_response::<_, PingResp>(&mut unhex(RESP_ERR).as_slice())
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Remote(ref m) if m == "boom"),
        "{err:?}"
    );
}

#[test]
fn exec_payloads() {
    let full = full_exec_req();
    assert_eq!(hex::encode(marshal_json(&full).unwrap()), EXEC_FULL);
    assert_eq!(
        serde_json::from_slice::<ExecReq>(&unhex(EXEC_FULL)).unwrap(),
        full
    );

    let min = ExecReq {
        argv: vec!["true".into()],
        ..Default::default()
    };
    assert_eq!(hex::encode(marshal_json(&min).unwrap()), EXEC_MIN);
    assert_eq!(
        serde_json::from_slice::<ExecReq>(&unhex(EXEC_MIN)).unwrap(),
        min
    );

    let exit = ExecExit {
        code: 137,
        oom_killed: true,
        error: "killed".into(),
    };
    assert_eq!(hex::encode(marshal_json(&exit).unwrap()), EXEC_EXIT);
    assert_eq!(
        serde_json::from_slice::<ExecExit>(&unhex(EXEC_EXIT)).unwrap(),
        exit
    );
}

#[test]
fn resize_and_signal() {
    assert_eq!(hex::encode(encode_resize(48, 132)), RESIZE);
    assert_eq!(decode_resize(&unhex(RESIZE)).unwrap(), (48, 132));
    assert_eq!(hex::encode(encode_signal(15)), SIGNAL);
    assert_eq!(decode_signal(&unhex(SIGNAL)).unwrap(), 15);
}

#[tokio::test]
async fn egress_dns_playground_headers() {
    let mut buf = Vec::new();
    write_egress_tcp_header(&mut buf, "198.18.0.5".parse().unwrap(), 443)
        .await
        .unwrap();
    assert_eq!(hex::encode(&buf), EGRESS);
    let (ip, port) = read_egress_tcp_header(&mut unhex(EGRESS).as_slice())
        .await
        .unwrap();
    assert_eq!((ip.to_string().as_str(), port), ("198.18.0.5", 443));

    let pkt = [0x12, 0x34, 0x01, 0x00, 0x00, 0x01];
    let mut buf = Vec::new();
    write_dns_frame(&mut buf, &pkt).await.unwrap();
    assert_eq!(hex::encode(&buf), DNS);
    assert_eq!(
        read_dns_frame(&mut unhex(DNS).as_slice()).await.unwrap(),
        pkt
    );

    let mut buf = Vec::new();
    write_playground_header(&mut buf, 3000).await.unwrap();
    assert_eq!(hex::encode(&buf), PLAYGROUND);
    assert_eq!(
        read_playground_header(&mut unhex(PLAYGROUND).as_slice())
            .await
            .unwrap(),
        3000
    );
}

#[tokio::test]
async fn raw_stdout_frame() {
    let f = Frame::new(FRAME_STDOUT, 42, Bytes::from_static(b"hello world"));
    let mut buf = Vec::new();
    write_frame(&mut buf, &f).await.unwrap();
    assert_eq!(hex::encode(&buf), STDOUT);
    assert_eq!(read_frame(&mut unhex(STDOUT).as_slice()).await.unwrap(), f);
}

#[tokio::test]
async fn mac_payloads() {
    let m = MacManifest {
        root: "app".into(),
        files: vec![MacFile {
            path: "a/b.swift".into(),
            size: 10,
            mode: 0o644,
            mtime_ns: 99,
        }],
    };
    let mut buf = Vec::new();
    write_mac_manifest(&mut buf, &m).await.unwrap();
    assert_eq!(hex::encode(&buf), MAC_MANIFEST);
    assert_eq!(
        read_mac_manifest(&mut unhex(MAC_MANIFEST).as_slice())
            .await
            .unwrap(),
        m
    );

    let exec = MacExecReq {
        argv: vec!["make".into()],
        dir: String::new(),
        env: BTreeMap::from([("B".into(), "2".into()), ("A".into(), "1".into())]),
    };
    assert_eq!(hex::encode(marshal_json(&exec).unwrap()), MAC_EXEC);
    assert_eq!(
        serde_json::from_slice::<MacExecReq>(&unhex(MAC_EXEC)).unwrap(),
        exec
    );
}
