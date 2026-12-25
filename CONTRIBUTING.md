# Contributing

Thank you for helping.

1. Fork the repository and branch from `dev`.
2. Make one change per pull request.
3. Run the checks.
4. Open the pull request against `dev`.

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

You can watch the window change while you write with [live mode](https://github.com/BatchRouter/CoreWiz/blob/dev/AI/instructions/live.md).

Say in the pull request what you tried and on which system. By contributing you agree that your work is licensed under Apache-2.0.

Everyone here follows the [code of conduct](CODE_OF_CONDUCT.md).
