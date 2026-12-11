cask "agent-usage-monitor" do
  arch arm: "Apple-Silicon", intel: "Intel"

  version "0.4.0"
  sha256 arm:   "0b6a2efae703da70fcd122ce0c67f1b419350cde68ed36bd9cd4d1be6ffe9543",
         intel: "68a4dd63cdf392cfc15f04557ebccce00a51438230649de089a1f75a721c4d9e"

  url "https://github.com/valenticus/agent-usage-monitor/releases/download/v#{version}/Agent-Usage-Monitor-#{version}-macOS-#{arch}.dmg"
  name "Agent Usage Monitor"
  desc "Menu bar monitor for Codex and Claude Code usage limits"
  homepage "https://github.com/valenticus/agent-usage-monitor"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on macos: ">= :sonoma"

  app "Agent Usage Monitor.app"

  uninstall quit: "com.valenticus.agent-usage-monitor"

  # Only `brew uninstall --zap` removes user data; a normal uninstall keeps it.
  zap trash: [
    "~/Library/Application Support/Agent Usage Monitor",
    "~/Library/Caches/com.valenticus.agent-usage-monitor",
    "~/Library/HTTPStorages/com.valenticus.agent-usage-monitor",
    "~/Library/Preferences/com.valenticus.agent-usage-monitor.plist",
    "~/Library/Saved Application State/com.valenticus.agent-usage-monitor.savedState",
  ]

  caveats <<~EOS
    Agent Usage Monitor is not notarized by Apple yet. On first launch macOS
    Gatekeeper may refuse to open it. To allow just this app, open
    System Settings > Privacy & Security and choose "Open Anyway" for
    Agent Usage Monitor. Do not disable Gatekeeper.

    The app runs in the menu bar and has no Dock icon.
  EOS
end
