# Homebrew formula: builds from the crates.io source archive.
class KubeOxide < Formula
  desc "k9s, kubectl, Helm, and Krew rewritten in Rust"
  homepage "https://www.sahilmgandhi.com/kube-oxide/"
  url "https://crates.io/api/v1/crates/kube-oxide/0.5.0/download"
  sha256 "e39b6f80faee969a48567c15a3b3664fe04d7da1869d65b5bf1e9db182409562"
  license "Apache-2.0"
  depends_on "rust" => :build
  def install
    system "cargo", "install", *std_cargo_args
  end
  test do
    assert_match "k9s-oxide", shell_output("#{bin}/k9s-oxide version")
  end
end
