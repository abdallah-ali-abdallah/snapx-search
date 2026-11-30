.PHONY: benchmark bench validate validate-vm vm-snapshot vm-teardown install install-linux install-macos uninstall uninstall-linux uninstall-macos update package package-stage package-smoke check-engine-deps platform macos-platform-check macos-check macos-gtk macos-app macos-sign macos-notarize macos-verify

# rust-toolchain.toml pins the workspace MSRV (1.97.1), so a plain `cargo` uses
# the right toolchain. Override CARGO to select another one explicitly, e.g.
# make install CARGO="cargo +1.97.1".
CARGO ?= cargo

# Host detection. The uname spellings Git Bash, MSYS and Cygwin return are folded
# into "windows"; WSL reports Linux and installs like a Linux desktop (WSLg
# provides the display). UNAME_S/UNAME_M stay overridable for tests.
UNAME_S ?= $(shell uname -s)
UNAME_M ?= $(shell uname -m)

ifeq ($(UNAME_S),Darwin)
SNAPX_OS := macos
else ifeq ($(UNAME_S),Linux)
SNAPX_OS := linux
else ifneq ($(filter MINGW% MSYS% CYGWIN%,$(UNAME_S)),)
SNAPX_OS := windows
else
SNAPX_OS := $(UNAME_S)
endif

# Diagnose what `make install` will select: make platform
platform:
	@printf 'os:   %s\narch: %s\nrust: %s\n' \
		"$(SNAPX_OS)" "$(UNAME_M)" "$$($(CARGO) --version 2>/dev/null || echo 'cargo not found')"

# Examples: BENCHMARK_ARGS="--profile smoke" or BENCHMARK_ARGS="--suite natural-v1 --profile smoke --mode lexical".
BENCHMARK_ARGS ?=
BENCH_CARGO ?= $(CARGO)
PACKAGE ?=
VM_TARGETS ?= --all --with-arch
SNAPSHOT_TARGETS ?= --all --with-arch

benchmark:
	$(BENCH_CARGO) build --release --bin snapx
	DYLD_LIBRARY_PATH="$(CURDIR)/Vendor/llama/lib:$${DYLD_LIBRARY_PATH:-}" \
	LD_LIBRARY_PATH="$(CURDIR)/Vendor/llama/lib:$${LD_LIBRARY_PATH:-}" \
		python3 -m scripts.bench.current $(BENCHMARK_ARGS)

bench: benchmark

# Search snapshot benchmark (release, ignored by normal tests).
bench-snapshot:
	$(BENCH_CARGO) test --release --locked --lib searcher::tests::search_while_indexing_bench -- --ignored --nocapture

# Package-backed OS session validation. Build a package first, then:
#   make validate-vm PACKAGE=target/package/arch/snapx-*.pkg.tar.zst
validate: validate-vm

validate-vm:
	@test -n "$(PACKAGE)" || (echo "validate-vm needs PACKAGE=<built package>" >&2; exit 2)
	scripts/validate/vm/run-session.sh $(VM_TARGETS) --package "$(PACKAGE)"

# Install the package into the stopped VMs and freeze the snapx-ready baseline.
vm-snapshot:
	@test -n "$(PACKAGE)" || (echo "vm-snapshot needs PACKAGE=<built package>" >&2; exit 2)
	scripts/validate/vm/snapshot-vms.sh $(SNAPSHOT_TARGETS) --package "$(PACKAGE)"

# Stop every Snapx VM and sweep leftover qemu processes. TEARDOWN_ARGS=--delete
# also removes the instances; TEARDOWN_ARGS="--delete --purge" clears host scratch.
TEARDOWN_ARGS ?=
vm-teardown:
	scripts/validate/vm/teardown-vms.sh $(TEARDOWN_ARGS)

# Build and install the current release for the current user. The target is
# chosen from the detected host: Linux installs the XDG user tree with a RUNPATH
# that finds the pinned llama libraries, macOS installs a signed, self-contained
# app bundle. Unsupported hosts fail with an explicit message instead of running
# the wrong installer.
INSTALL_SKIP_HELPERS ?= 0
# 1 opens Snapx when installation finishes, background starts it in the tray,
# 0 leaves it stopped.
INSTALL_START ?= 1

ifeq ($(SNAPX_OS),macos)
install: install-macos
uninstall: uninstall-macos
else ifeq ($(SNAPX_OS),linux)
install: install-linux
uninstall: uninstall-linux
else
install uninstall:
	@echo "make $@: unsupported platform $(UNAME_S) ($(UNAME_M))." >&2
	@echo "Supported: macOS 13+ on Apple Silicon, and Linux desktops (including WSL2 with WSLg)." >&2
	@echo "Other systems: build from source, use a distribution package, or run 'make platform' to check detection." >&2
	@exit 2
endif

install-linux:
	@echo "==> Installing Snapx for Linux ($(UNAME_M))"
	bash scripts/build-decision-runtime.sh
	RUSTFLAGS="$${RUSTFLAGS:-} -C link-arg=-Wl,-rpath,\$$ORIGIN/../lib" \
		$(CARGO) build --release --locked -p snapx-app --bin snapx
	RUSTFLAGS="$${RUSTFLAGS:-} -C link-arg=-Wl,-rpath,\$$ORIGIN/../lib" \
		$(CARGO) build --release --locked -p snapx-gtk
	SNAPX_INSTALL_START=$(INSTALL_START) \
	SNAPX_INSTALL_SKIP_HELPERS=$(INSTALL_SKIP_HELPERS) ./app/install.sh

# Snapx.app is an arm64 bundle with LSMinimumSystemVersion=13.0 (see
# scripts/package/macos/build-app.sh). Check before spending a release build, so
# an Intel Mac or an older macOS gets a clear error instead of a broken app.
macos-platform-check:
	@echo "==> Installing Snapx for macOS ($(UNAME_M))"
	@[ "$(UNAME_M)" = arm64 ] || { \
		echo "make install: Snapx.app targets Apple Silicon (arm64); this host reports $(UNAME_M)." >&2; \
		echo "Build from source instead: $(CARGO) build --release -p snapx-app --bin snapx" >&2; \
		exit 2; }
	@os_version=$$(sw_vers -productVersion 2>/dev/null || echo 0); \
	major=$${os_version%%.*}; \
	[ "$$major" -ge 13 ] 2>/dev/null || { \
		echo "make install: macOS 13 or newer is required; found $$os_version." >&2; \
		exit 2; }

install-macos: macos-platform-check macos-app
	scripts/package/macos/sign.sh --adhoc --app "$(MACOS_APP)"
	SNAPX_INSTALL_START="$(INSTALL_START)" scripts/package/macos/install.sh \
		--app "$(MACOS_APP)" --destination "$(MACOS_INSTALL_DIR)/Snapx.app"

uninstall-linux:
	./app/install.sh --uninstall

uninstall-macos:
	scripts/package/macos/install.sh --uninstall --destination "$(MACOS_INSTALL_DIR)/Snapx.app"

update: install

# Distro package lanes; FORMAT is smoke, stage, arch, fedora or debian.
FORMAT ?= smoke
package:
	scripts/package/build.sh $(FORMAT)

package-stage:
	scripts/package/build.sh stage

package-smoke:
	scripts/package/build.sh smoke

check-engine-deps:
	scripts/check-engine-deps.sh

# macOS app bundle. Signing/notarizing need a Developer ID identity and a
# notarytool keychain profile; use MACOS_SIGN_ARGS=--adhoc for an ad-hoc signed
# pull-request check (not distributable).
MACOS_OUTPUT ?= target/package/macos
MACOS_APP ?= $(MACOS_OUTPUT)/Snapx.app
MACOS_INSTALL_DIR ?= $(HOME)/Applications
MACOS_SIGN_ARGS ?=
MACOS_NOTARY_ARGS ?=
MACOS_VERIFY_ARGS ?=

# Headless macOS gate. Several watcher, helper and mock-server tests assert
# wall-clock bounds; one thread keeps those checks deterministic on macOS.
macos-check:
	$(CARGO) check --locked --no-default-features -p snapx-app --bin snapx
	$(CARGO) test --locked --no-default-features -p snapx --lib -- --test-threads=1
	$(CARGO) test --locked --no-default-features -p snapx-app --lib -- --test-threads=1
	$(CARGO) test --locked --no-default-features -p snapx-app --bin snapx --test mcp -- --test-threads=1

macos-gtk:
	scripts/package/macos/gtk-conda.sh

macos-app:
	bash scripts/package/macos/preview-runtime.sh
	bash scripts/package/macos/build-decision-runtime.sh
	scripts/package/macos/build-app.sh --output "$(MACOS_OUTPUT)"

macos-sign:
	scripts/package/macos/sign.sh --app "$(MACOS_APP)" $(MACOS_SIGN_ARGS)

macos-notarize:
	scripts/package/macos/notarize.sh --app "$(MACOS_APP)" $(MACOS_NOTARY_ARGS)

macos-verify:
	scripts/package/macos/verify.sh --app "$(MACOS_APP)" $(MACOS_VERIFY_ARGS)
