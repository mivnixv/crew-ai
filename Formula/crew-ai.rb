class CrewAi < Formula
  desc "Provider-agnostic agent swarm CLI"
  homepage "https://github.com/mivnixv/crew-ai"
  version "0.2.0"

  on_arm do
    url "https://github.com/mivnixv/crew-ai/releases/download/v0.2.0/crew-ai-macos-arm64.tar.gz"
    sha256 "d9c9f84a628d023a591cfcd77dc1f18dc916e0cc16edd2a518e749c8e65fba13"
  end

  on_intel do
    url "https://github.com/mivnixv/crew-ai/releases/download/v0.2.0/crew-ai-macos-x64.tar.gz"
    sha256 "b6a5ea2797fbf1b28a210eaa2debdfdba841a35bc2cfcbafe201b888516c6b6d"
  end

  depends_on macos: :monterey

  def install
    bin.install "crew-ai"
  end

  def caveats
    "Run crew-ai init to create the default configuration and prompt files."
  end

  test do
    assert_equal version.to_s, shell_output("#{bin}/crew-ai --version").strip
  end
end
