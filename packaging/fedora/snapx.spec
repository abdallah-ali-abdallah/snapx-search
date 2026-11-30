%global debug_package %{nil}
# Local Fedora packaging: build from the checkout root with
#   scripts/package/build.sh fedora
# or directly:
#   rpmbuild -bb packaging/fedora/snapx.spec
# The spec has no Source0 tarball; it builds the tree rpmbuild was invoked from. That is what the
# build driver and this repository's packaging files expect, and it fails loudly when invoked
# from anywhere else.
%global repo_root %(pwd)
%global cargo_target %{_builddir}/snapx-target
# llama.cpp is bundled privately under /usr/lib/snapx. Its sonames must not become public RPM
# provides or unresolved automatic requires.
%global __provides_exclude ^lib(llama|mtmd|ggml).*$
%global __requires_exclude ^lib(llama|mtmd|ggml).*$

Name:           snapx
Version:        0.1.0
Release:        1%{?dist}
Summary:        Search your files by what's in them

License:        MIT
URL:            https://github.com/topics/snapx-search
BuildRequires:  rust cargo
BuildRequires:  gcc gcc-c++
BuildRequires:  cmake ninja-build git
BuildRequires:  pkgconfig(gtk4)
BuildRequires:  pkgconfig(shumate-1.0) >= 1.2
BuildRequires:  patchelf
BuildRequires:  desktop-file-utils
Requires:       gtk4
Requires:       libshumate
Requires:       hicolor-icon-theme
Requires(post):   desktop-file-utils
Requires(postun): desktop-file-utils
Requires(post):   gtk-update-icon-cache
Requires(postun): gtk-update-icon-cache
Recommends:     ffmpeg-free
Recommends:     poppler-utils
Recommends:     libheif
Recommends:     tesseract

%description
Snapx searches indexed files by their contents: documents, scans, screenshots, photos, recordings,
and code. This package builds the GTK4 launcher, the `snapx` CLI and the pinned llama.cpp
embedding runtime. Index and settings live per user; the package itself installs under /usr.

%prep
# No source archive: this spec builds the checkout it was invoked from (see repo_root above).

%build
cd %{repo_root}
if [ ! -x scripts/package/stage.sh ]; then
  echo "snapx.spec must be built from the repository root (got %{repo_root})" >&2
  exit 1
fi
./scripts/build-llama.sh
bash ./scripts/build-decision-runtime.sh
# A package-local target keeps stale checkout artifacts out of the package. Separate invocations
# keep the two ThinLTO package links deterministic; concurrent links of the shared
# ring/libsqlite3 static archives have failed intermittently with the release profile.
rm -rf %{cargo_target}
export CARGO_TARGET_DIR=%{cargo_target}
cargo build --locked --release -p snapx-app
cargo build --locked --release -p snapx-gtk

%install
cd %{repo_root}
./scripts/package/stage.sh --destdir %{buildroot} --prefix %{_prefix} \
  --bindir %{cargo_target}/release

%post
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q %{_datadir}/applications || :
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t %{_datadir}/icons/hicolor 2>/dev/null || :
fi

%postun
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q %{_datadir}/applications || :
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t %{_datadir}/icons/hicolor 2>/dev/null || :
fi

%files
%{_bindir}/snapx
%{_bindir}/snapx-quick
%{_prefix}/lib/snapx/
%{_datadir}/applications/org.snapxsearch.Snapx.desktop
%{_datadir}/icons/hicolor/scalable/apps/org.snapxsearch.Snapx.svg
%{_datadir}/snapx/
%license %{_datadir}/licenses/snapx/LICENSE

%changelog
* Sun Nov 22 2026 Snapx maintainers - 0.1.0-1
- Initial Fedora package: GTK4 launcher, CLI, and pinned llama.cpp runtime.
