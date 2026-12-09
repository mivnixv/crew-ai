class CrewAi < Formula
  desc "Provider-agnostic agent swarm CLI"
  homepage "https://github.com/mivnixv/crew-ai"
  version "0.1.0"

  on_arm do
    url "https://github.com/mivnixv/crew-ai/releases/download/v0.1.0/crew-ai-macos-arm64.tar.gz"
    sha256 "cddea7f8e5d73009cb60670f621a4f515f4de8f88af87571f25fbaa193647c4a"
  end

  on_intel do
    url "https://github.com/mivnixv/crew-ai/releases/download/v0.1.0/crew-ai-macos-x64.tar.gz"
    sha256 "7d4f619127f7db861b0bebb5f4b803f11e9227edb7b91ec234c2965136b5a2f9"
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
