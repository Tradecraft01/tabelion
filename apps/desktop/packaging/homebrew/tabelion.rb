# Homebrew cask (tap: Tradecraft01/homebrew-tabelion). The release script fills `sha256`
# with the notarized .dmg's checksum (package-macos.sh prints it).
cask "tabelion" do
  version "0.1.0"
  sha256 "REPLACE_WITH_DMG_SHA256"

  url "https://github.com/Tradecraft01/tabelion/releases/download/v#{version}/Tabelion-#{version}.dmg"
  name "Tabelion"
  desc "The door and the record for your AI context; works with every model, owned by none"
  homepage "https://github.com/Tradecraft01/tabelion"

  depends_on macos: ">= :ventura"

  app "Tabelion.app"
  # The CLI and daemon ship inside the app; put `tabelion` on PATH.
  binary "#{appdir}/Tabelion.app/Contents/MacOS/tabelion"

  uninstall quit:      "org.tabelion.desktop",
            launchctl: "org.tabelion.desktop"

  # Never removes ~/.tabelion: that is the user's data, not the app's.
  zap trash: "~/Library/LaunchAgents/org.tabelion.desktop.plist"
end
