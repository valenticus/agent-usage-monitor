cask "agent-usage-monitor" do
  arch arm: "Apple-Silicon", intel: "Intel"

  version "0.6.3"
  sha256 arm:   "04ab123a15ef127a93481153c206b1e537161330cb44f424c45f2cd7724bfb7f",
         intel: "0d67f1b8c4b292ebf78f6dbfebe99fdb02f9a84bde7c79db27488c7b3f1f93fd"

  url "https://github.com/valenticus/agent-usage-monitor/releases/download/v#{version}/Agent-Usage-Monitor-#{version}-macOS-#{arch}.dmg"
  name "Agent Usage Monitor"
  desc "Menu bar monitor for Codex and Claude Code usage limits"
  homepage "https://github.com/valenticus/agent-usage-monitor"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on macos: :sonoma

  app "Agent Usage Monitor.app"

  # This ownership marker is independent of appdir and HOMEBREW_PREFIX. It is
  # only a notice/channel signal; AUM never treats it as update permission.
  postflight_steps do
    mkdir_p "Library/Application Support/Agent Usage Monitor", base: :home
    write_file "Library/Application Support/Agent Usage Monitor/install-channel",
               "channel=homebrew\n",
               base: :home
  end

  # Remove only this exact marker. Settings and user data remain intact unless
  # the user explicitly requests --zap.
  uninstall_postflight_steps do
    if_path_exists "Library/Application Support/Agent Usage Monitor/install-channel", base: :home do
      remove "Library/Application Support/Agent Usage Monitor/install-channel", base: :home
    end
  end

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
