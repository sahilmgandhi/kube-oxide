# Homebrew formula template — fill url/sha256 per release.
class KubeOxide < Formula
  desc "Rust port of k9s: Kubernetes cluster TUI"
  homepage "https://github.com/sahilmgandhi/kube-oxide"
  url "https://github.com/sahilmgandhi/kube-oxide/archive/refs/tags/v0.1.0.tar.gz"
  sha256 "REPLACE_WITH_RELEASE_SHA256"
  license "Apache-2.0"
  depends_on "rust" => :build
  def install
    system "cargo", "install", *std_cargo_args
  end
  test do
    assert_match "kube-oxide", shell_output("#{bin}/kube-oxide version")
  end
end
