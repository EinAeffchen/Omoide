# SHELL := /usr/bin/bash
# .SHELLFLAGS := -ec

ENV_FILE ?= omoide.env
DOCKERFILE ?= Dockerfile
VERSION = $(shell python scripts/release.py version)
DOCKER_TARGETS := docker-start docker-down push

.PHONY: up build dev setup docker-start docker-down backup build-image \
	release push \
	rust-tools rust-fetch rust-web rust-web-release rust-desktop rust-desktop-dev \
	rust-run rust-run-web rust-dev rust-check

ifneq (,$(filter $(DOCKER_TARGETS),$(MAKECMDGOALS)))
	ifndef ENV_FILE
		ENV_FILE := omoide.env
	endif
endif

ifneq ($(strip $(wildcard $(ENV_FILE))),)
	include $(ENV_FILE)
	# `export` works in GNU Make on Windows and Unix. The former grep/cut
	# command was evaluated while Make parsed this file and prevented
	# `make build` from running under Windows' default command shell.
	export
endif

up: 
	$(MAKE) rust-run

build: 
	$(MAKE) rust-desktop

dev:
	$(MAKE) rust-dev

setup:
	@echo "--- Creating mount directories from $(ENV_FILE) ---"
	@test -n "$(HOST_MEDIA_DIR)" || (echo "ERROR: HOST_MEDIA_DIR is not set in $(ENV_FILE)"; exit 1)
	@test -n "$(HOST_DATA_DIR)" || (echo "ERROR: HOST_DATA_DIR is not set in $(ENV_FILE)"; exit 1)
	@mkdir -p "$(HOST_MEDIA_DIR)" && echo "OK: $(HOST_MEDIA_DIR)"
	@mkdir -p "$(HOST_DATA_DIR)" && echo "OK: $(HOST_DATA_DIR)"
	@chown 1000:1000 "$(HOST_MEDIA_DIR)" "$(HOST_DATA_DIR)" || echo "Warning: could not set ownership to 1000:1000 — run 'sudo chown 1000:1000 $(HOST_MEDIA_DIR) $(HOST_DATA_DIR)' if the container cannot write to these directories"

docker-start: setup
	docker compose up --build -d

docker-down:
	@echo "--- Using Docker environment from $(ENV_FILE) ---"
	@test -n "$(HOST_MEDIA_DIR)" || (echo "HOST_MEDIA_DIR from omoide.env is not set"; exit 1)
	PUID=$(shell id -u) PGID=$(shell id -g) docker compose down

backup:
	sqlite3 ".backup ${HOST_DATA_DIR}/omoide.db '${HOST_MEDIA_DIR}/db.backup'"

build-image:
	docker buildx build \
		--file "$(DOCKERFILE)" \
		--platform linux/amd64,linux/arm64/v8 \
		--build-arg APP_VERSION=${VERSION} \
		-t einaeffchen/omoide:latest \
		-t einaeffchen/omoide:${VERSION} \
		--push \
		.

# Set the version, roll CHANGELOG.md, commit, tag, then build and publish.
# V: patch | minor | major | an exact version like 0.8.0. Without V, the
# Rust workspace version is released if it is not tagged yet, else the next
# patch version.
release:
	python scripts/release.py $(V)
	$(MAKE) push

# GitHub builds the native packages and Rust CPU/GPU images. No local Docker
# daemon is required. build-image explicitly publishes the Rust runtime to Docker Hub.
push:
	python scripts/release.py version
	git push --atomic origin HEAD v${VERSION}

# --- Rust app (local build and run) -----------------------------------------
# Needs only Rust: the logic lives in rust/tools/xtask (`cargo xtask`), which
# behaves the same under cmd, PowerShell and Git Bash. On Windows it downloads
# the pinned build tools and the ONNX Runtime (DirectML) and libheif DLLs into
# out/tools/ on first use (override with ORT_DIR / HEIF_DIR; ORT_STATIC=1 links
# ONNX Runtime statically).
#
#   make rust-tools       show the tools and DLLs in use (and the test env vars)
#   make rust-fetch       download missing pinned tools and DLLs (Windows)
#   make rust-desktop     build the release web bundle + desktop app, staged in out/desktop/
#   make rust-run         start the newest staged app on the default (dev) profile
#   make rust-dev         rebuild only the web frontend (debug) and run it in the staged app
#   make rust-check       WASM clippy and omoide-web unit tests
#
# CONFIG_DIR=<folder> runs the app with another configuration directory.
XTASK := cd rust && cargo xtask
RUN_ARGS := $(if $(CONFIG_DIR),--config-dir "$(CONFIG_DIR)",)

rust-tools:
	$(XTASK) tools

rust-fetch:
	$(XTASK) fetch

rust-web:
	$(XTASK) web

rust-web-release:
	$(XTASK) web --release

rust-desktop:
	$(XTASK) desktop

# Faster development executable; reuses the existing release web bundle.
rust-desktop-dev:
	$(XTASK) desktop --dev --skip-web

rust-run:
	$(XTASK) run $(RUN_ARGS)

rust-run-web:
	$(XTASK) run --web-dev $(RUN_ARGS)

rust-dev: rust-web rust-run-web

rust-check:
	$(XTASK) check
