# fastllm development tasks. `make` or `make help` lists them.
#
# The gateway builds with Cargo alone: the web UI is embedded only when
# web/dist exists (see crates/server/build.rs), so `make build` needs no
# Node. `make release` builds the UI first so the binary ships with it.

CARGO ?= cargo
PNPM  ?= pnpm
WEB   := web
DOCKER ?= docker
IMAGE ?= fastllm
PLATFORM ?=
PLATFORMS ?= linux/amd64,linux/arm64
OCI_OUTPUT ?= target/fastllm.oci.tar

.DEFAULT_GOAL := help

## ---------------------------------------------------------------- build

.PHONY: build
build: ## Build the gateway (debug)
	$(CARGO) build

.PHONY: release
release: web ## Build the web UI, then the gateway (release, UI embedded)
	$(CARGO) build --release

.PHONY: run
run: web ## Build the web UI, then run the gateway on 127.0.0.1:8080; data/ holds the database and its key
	FASTLLM_LISTEN=$${FASTLLM_LISTEN:-127.0.0.1:8080} $(CARGO) run -p fastllm -- serve

.PHONY: run-api
run-api: ## Run the gateway without rebuilding the web UI (pair with `make web-dev`)
	FASTLLM_LISTEN=$${FASTLLM_LISTEN:-127.0.0.1:8080} $(CARGO) run -p fastllm -- serve

.PHONY: keygen
keygen: ## Print a new master key (for FASTLLM_SECRET_KEY)
	@$(CARGO) run -q -p fastllm -- keygen

.PHONY: docker
docker: ## Build and load a single-platform image (override PLATFORM and IMAGE)
	$(DOCKER) buildx build --load $(if $(strip $(PLATFORM)),--platform "$(PLATFORM)") --tag "$(IMAGE)" .

# The OCI exporter needs a compatible Buildx builder such as docker-container.
# Select it with BUILDX_BUILDER or docker buildx use.
.PHONY: docker-multi
docker-multi: ## Export a multi-platform OCI archive (override PLATFORMS and OCI_OUTPUT)
	mkdir -p "$(dir $(OCI_OUTPUT))"
	$(DOCKER) buildx build --platform "$(PLATFORMS)" --tag "$(IMAGE)" --output "type=oci,dest=$(OCI_OUTPUT)" .

.PHONY: docker-push
docker-push: ## Build and publish a multi-platform image (set IMAGE to the registry tag)
	$(DOCKER) buildx build --platform "$(PLATFORMS)" --tag "$(IMAGE)" --push .

## ---------------------------------------------------------------- check

.PHONY: check
check: fmt-check clippy test ts-check web-lint web-test ## Everything CI should pass

.PHONY: test
test: ## Run every test in the workspace
	$(CARGO) test --workspace

.PHONY: test-core
test-core: ## Run the core crate's tests only (fast)
	$(CARGO) test -p fastllm-core

.PHONY: clippy
clippy: ## Lint every crate, target and feature; warnings fail
	$(CARGO) clippy --workspace --all-targets --all-features -- -D warnings

.PHONY: deny
deny: ## Check dependency licenses, sources and security advisories (needs cargo-deny)
	$(CARGO) deny check

.PHONY: fmt
fmt: ## Format the Rust code
	$(CARGO) fmt --all

.PHONY: fmt-check
fmt-check: ## Fail if the Rust code is not formatted
	$(CARGO) fmt --all --check

## ---------------------------------------------------------------- web UI

$(WEB)/node_modules: $(WEB)/package.json $(wildcard $(WEB)/pnpm-lock.yaml)
	cd $(WEB) && $(PNPM) install
	@touch $@

.PHONY: web
web: $(WEB)/node_modules ## Build the web UI into web/dist
	cd $(WEB) && $(PNPM) build

.PHONY: web-dev
web-dev: $(WEB)/node_modules ## Serve the web UI with hot reload (pair with `make run-api`)
	cd $(WEB) && $(PNPM) dev

.PHONY: web-lint
web-lint: $(WEB)/node_modules ## Lint and type-check the web UI
	cd $(WEB) && $(PNPM) lint && $(PNPM) typecheck

.PHONY: web-test
web-test: $(WEB)/node_modules ## Run the web UI's unit tests
	cd $(WEB) && $(PNPM) test

## ---------------------------------------------------------------- generated code

.PHONY: ts
ts: $(WEB)/node_modules ## Regenerate the admin API's TypeScript types
	$(CARGO) xtask gen-ts

.PHONY: ts-check
ts-check: $(WEB)/node_modules ## Fail if the TypeScript types are stale
	$(CARGO) xtask gen-ts --check

## ---------------------------------------------------------------- benchmarks

.PHONY: bench
bench: ## Run the protocol benchmarks (criterion)
	$(CARGO) bench -p fastllm-protocol

.PHONY: load
load: ## Run the end-to-end relay load harness; ARGS, e.g. --requests 2000 --mode stream
	$(CARGO) run --release -p fastllm-server --example relay_load -- $(ARGS)

.PHONY: specs
specs: ## Download the official API specs into reference/official
	scripts/fetch-official-specs.sh

.PHONY: check-specs
check-specs: ## Compare the protocol wire types with the official specs
	$(CARGO) xtask check-specs

## ---------------------------------------------------------------- misc

.PHONY: clean
clean: ## Remove Cargo's target directory and web/dist
	$(CARGO) clean
	rm -rf $(WEB)/dist

.PHONY: help
help: ## List the tasks
	@awk 'BEGIN { FS = ":.*## " } \
		/^## -+ / { sub(/^## -+ /, ""); printf "\n%s\n", $$0; next } \
		/^[a-zA-Z_-]+:.*## / { printf "  %-12s %s\n", $$1, $$2 }' \
		$(MAKEFILE_LIST)
