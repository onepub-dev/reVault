//! Cost of a single recipient wrap and owner signature with the current suite.
use criterion::{criterion_group, criterion_main, Criterion};
use revault_lockbox_api::{ContactKeyPair, OwnerSigningKeyPair};
use std::hint::black_box;

fn crypto_suite(c: &mut Criterion) {
    let contact = ContactKeyPair::generate().unwrap();
    let recipient = contact.public_key();
    let key = [0x34; 32];
    let wrapped = recipient.encrypt(&key).unwrap();
    assert_eq!(contact.decrypt(&wrapped).unwrap(), key);
    let owner = OwnerSigningKeyPair::generate().unwrap();
    let verifier = owner.public_key();
    let message = b"revault benchmark: owner message";
    let signature = owner.sign_detached(message);
    verifier.verify_detached(message, &signature).unwrap();

    let mut group = c.benchmark_group("crypto_suite");
    group.bench_function("contact_wrap", |b| {
        b.iter(|| recipient.encrypt(black_box(&key)).unwrap())
    });
    group.bench_function("contact_unwrap", |b| {
        b.iter(|| contact.decrypt(black_box(&wrapped)).unwrap())
    });
    group.bench_function("owner_sign", |b| {
        b.iter(|| owner.sign_detached(black_box(message)))
    });
    group.bench_function("owner_verify", |b| {
        b.iter(|| {
            verifier
                .verify_detached(black_box(message), &signature)
                .unwrap()
        })
    });
    group.finish();
}

criterion_group!(benches, crypto_suite);
criterion_main!(benches);
