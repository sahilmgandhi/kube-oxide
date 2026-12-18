# Homebrew formula: builds from the crates.io source archive.
class KubeOxide < Formula
  desc "k9s, kubectl, Helm, and Krew rewritten in Rust"
  homepage "https://www.sahilmgandhi.com/kube-oxide/"
  url "https://crates.io/api/v1/crates/kube-oxide/0.5.0/download"
  sha256 "7e6676dd2582892b6fabcb3f0c0407e746a9aa68dc95083a5f48095b066a51f9"
  license "Apache-2.0"
  depends_on "rust" => :build
  def install
    system "cargo", "install", *std_cargo_args
  end
  test do
    assert_match "k9s-oxide", shell_output("#{bin}/k9s-oxide version")
  end
end
