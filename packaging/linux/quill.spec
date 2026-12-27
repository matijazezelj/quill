# Keep the already stripped executable byte-identical across release formats.
%undefine __brp_strip_comment_note

Name: quill
Version: %{quill_version}
Release: 1
Summary: Keyboard-driven WebKit browser
# quill itself is MIT; the rest is in THIRD-PARTY.txt.
License: MIT AND LGPL-2.1-or-later AND MPL-2.0
URL: https://github.com/matijazezelj/quill
Requires: webkit2gtk4.1 >= 2.40
Requires: gtk3
Requires: gstreamer1-plugins-good
Requires: libfido2
Requires: dbus-libs

%description
A minimal keyboard-driven browser with link hints and content blocking.

%install
mkdir -p %{buildroot}
cp -a "%{staging}/usr" %{buildroot}/

%files
/usr/bin/quill
/usr/lib/quill
/usr/share/applications/quill.desktop
/usr/share/icons/hicolor/512x512/apps/quill.png
/usr/share/quill
%license /usr/share/licenses/quill
