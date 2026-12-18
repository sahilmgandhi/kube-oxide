# Homebrew formula: builds from the crates.io source archive.
class KubeOxide < Formula
  desc "k9s, kubectl, Helm, and Krew rewritten in Rust"
  homepage "https://www.sahilmgandhi.com/kube-oxide/"
  url "https://crates.io/api/v1/crates/kube-oxide/0.5.0/download"
  sha256 "a7dff09d63208b3d9bfabfb6da848bc60ce5330ca1167cd9a4c4127ab3dfac73"
  license "Apache-2.0"
  depends_on "rust" => :build
  def install
    system "cargo", "install", *std_cargo_args
  end
  test do
    assert_match "k9s-oxide", shell_output("#{bin}/k9s-oxide version")
  end
end
