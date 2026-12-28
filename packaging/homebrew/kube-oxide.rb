# Homebrew formula: builds from the crates.io source archive.
class KubeOxide < Formula
  desc "k9s, kubectl, Helm, and Krew rewritten in Rust"
  homepage "https://www.sahilmgandhi.com/kube-oxide/"
  url "https://crates.io/api/v1/crates/kube-oxide/1.5.0/download"
  sha256 "93c206c0f72d5664607a2272265799cc57b0b9ea8da1a62b818aeb49e8d962d4"
  license "Apache-2.0"
  depends_on "rust" => :build
  def install
    system "cargo", "install", *std_cargo_args
    # One multicall binary (#86); the eight tool names are symlinks.
    %w[k9s-oxide k9s-o kubectl-oxide ko-ctl helm-oxide h-o krew-oxide k-o].each do |name|
      bin.install_symlink bin/"kube-oxide" => name
    end
  end
  test do
    assert_match "k9s-oxide", shell_output("#{bin}/k9s-oxide version")
    assert_match "k9s-oxide", shell_output("#{bin}/kube-oxide k9s version")
  end
end
