SKILL_DIRS := $(HOME)/.claude/skills $(HOME)/.agents/skills

.PHONY: install uninstall check

install:
	cargo install --path . --locked
	@for d in $(SKILL_DIRS); do mkdir -p $$d && ln -sfn $(CURDIR)/skills/orch $$d/orch && echo "linked $$d/orch"; done

uninstall:
	cargo uninstall agent-orchestration
	@for d in $(SKILL_DIRS); do [ -L $$d/orch ] && rm $$d/orch && echo "removed $$d/orch"; done; true

check:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings
	cargo test
