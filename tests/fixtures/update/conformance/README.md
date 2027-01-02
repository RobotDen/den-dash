# Rekor v2 test vectors

The directories here are copied unchanged from the
[sigstore-conformance](https://github.com/sigstore/sigstore-conformance) test suite
(`test/assets/bundle-verify/`, at commit b65857fd4b701d20f1b0280a366a48de81df5ba5), which is licensed
under the Apache License 2.0. Each holds a bundle, the trust root it is checked against, and a README
saying what it tests. Those whose names end in `_fail` must not verify.

`tests/update_rekor_v2.rs` runs them through the provenance check.
