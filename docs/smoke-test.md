# Smoke test

The CLI tests use the mock driver and `tests/contract.rs` only checks driver basics. This trial drives real agents
through Rex, so run it before a release and after any change to delivery, waiting, pane lifecycle or the Rex driver.

## How to run it

1. `make check`, then `make install` so the trial uses the current build.
2. `CONCH_TEST_REX=1 cargo test --test contract -- --ignored` for the live driver contract.
3. Start a Claude tester in a new Rex pane from a folder Claude Code already trusts (a fresh folder stops at the
   trust prompt), with the tester prompt as its first message:

   ```sh
   p="$PWD/docs/smoke-test-prompt.md"   # run from the repo root
   rex split --focus=false --interactive -- zsh -c "cd ~/workspace && claude \"\$(cat $p)\""
   ```

   The prompt is in `docs/smoke-test-prompt.md`.
4. Wait for `TRIAL DONE`, read the report, then close the tester's pane.

The trial takes 10 to 20 minutes and starts several real Claude workers.

## After a rename or new feature

Add a section to `docs/smoke-test-prompt.md` for whatever changed, for example a list of the fixes to verify, or a check that
no old name is left in `--help`, `conch skill get`, the worker prompt, worker env vars, branch names and report
paths.
