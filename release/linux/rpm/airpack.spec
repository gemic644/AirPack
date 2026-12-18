# Built by release/linux/rpm/package.sh from the already compiled binaries.
Name:           airpack
Version:        %{airpack_version}
Release:        1
Summary:        Archive manager and CLI with a native desktop interface
License:        MIT OR Apache-2.0
URL:            https://github.com/gemic644/AirPack
ExclusiveArch:  x86_64

# CPUI loads the window-system and font libraries at run time by soname.
Requires:       fontconfig
Requires:       libX11.so.6()(64bit)
Requires:       libX11-xcb.so.1()(64bit)
Requires:       libxcb.so.1()(64bit)
Requires:       libXcursor.so.1()(64bit)
Requires:       libXi.so.6()(64bit)
Requires:       libXrandr.so.2()(64bit)
Requires:       libxkbcommon.so.0()(64bit)
Requires:       libxkbcommon-x11.so.0()(64bit)
Requires:       libwayland-client.so.0()(64bit)
Recommends:     (dejavu-sans-fonts or dejavu-fonts)

%global debug_package %{nil}
%global source_date_epoch_from_changelog 0
%global __os_install_post %{nil}
%global _build_id_links none

%description
AirPack creates, extracts, tests, updates and browses archives.
It supports 7z, zip, tar and compressed streams, plus read-only RAR,
ISO, CAB, RPM and CPIO.

%install
src=%{airpack_files}
install -Dm755 "$src/airpack" %{buildroot}%{_bindir}/airpack
install -Dm755 "$src/airpack-app" %{buildroot}%{_bindir}/airpack-app
install -Dm644 "$src/airpack.desktop" %{buildroot}%{_datadir}/applications/airpack.desktop
install -Dm644 "$src/airpack.png" %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/airpack.png
install -Dm644 "$src/LICENSE-MIT" "$src/LICENSE-APACHE" "$src/THIRD_PARTY_NOTICES.md" \
  -t %{buildroot}%{_datadir}/licenses/airpack

%files
%{_bindir}/airpack
%{_bindir}/airpack-app
%{_datadir}/applications/airpack.desktop
%{_datadir}/icons/hicolor/256x256/apps/airpack.png
%{_datadir}/licenses/airpack
