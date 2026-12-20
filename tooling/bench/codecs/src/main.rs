#![forbid(unsafe_code)]

use std::hint::black_box;
use std::time::Instant;

use rkyv::rancor::Error;
use serde_bytes::ByteBuf;

fn measure(
    codec: &str,
    raw: &Vec<u8>,
    round: usize,
    mut call: impl FnMut(&Vec<u8>) -> (usize, Vec<u8>),
) {
    let (length, check) = call(raw);
    assert_eq!(&check, raw);
    let calls = (262144 / raw.len()).clamp(8, 2048);
    let start = Instant::now();
    for _ in 0..calls {
        black_box(call(black_box(raw)));
    }
    println!(
        "{codec},{},{length},{round},{calls},{}",
        raw.len(),
        start.elapsed().as_nanos()
    );
}

fn main() {
    println!("codec,raw,encoded,round,calls,ns");
    for n in [64, 4096, 65536] {
        let data: Vec<_> = (0..n).map(|i| (i * 107 + i / 256) as u8).collect();
        let mut order = ["bincode", "postcard", "bitcode", "rkyv", "msgpack", "json"];
        for round in 0..12 {
            order.rotate_left(1);
            for codec in order {
                measure(codec, &data, round, |bytes| match codec {
                    "bincode" => {
                        let blob = bincode::serialize(serde_bytes::Bytes::new(bytes)).unwrap();
                        (
                            blob.len(),
                            bincode::deserialize::<ByteBuf>(&blob).unwrap().into_vec(),
                        )
                    }
                    "postcard" => {
                        let blob = postcard::to_allocvec(serde_bytes::Bytes::new(bytes)).unwrap();
                        (
                            blob.len(),
                            postcard::from_bytes::<ByteBuf>(&blob).unwrap().into_vec(),
                        )
                    }
                    "bitcode" => {
                        let blob = bitcode::encode(bytes);
                        (blob.len(), bitcode::decode(&blob).unwrap())
                    }
                    "rkyv" => {
                        let blob = rkyv::to_bytes::<Error>(bytes).unwrap();
                        let archived =
                            rkyv::access::<rkyv::vec::ArchivedVec<u8>, Error>(&blob).unwrap();
                        (blob.len(), archived.to_vec())
                    }
                    "msgpack" => {
                        let blob = rmp_serde::to_vec(serde_bytes::Bytes::new(bytes)).unwrap();
                        (
                            blob.len(),
                            rmp_serde::from_slice::<ByteBuf>(&blob).unwrap().into_vec(),
                        )
                    }
                    _ => {
                        let blob = serde_json::to_vec(bytes).unwrap();
                        (blob.len(), serde_json::from_slice(&blob).unwrap())
                    }
                });
            }
        }
    }
}
