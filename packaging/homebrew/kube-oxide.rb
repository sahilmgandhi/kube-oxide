# Homebrew formula: builds from the crates.io source archive.
class KubeOxide < Formula
  desc "k9s, kubectl, Helm, and Krew rewritten in Rust"
  homepage "https://www.sahilmgandhi.com/kube-oxide/"
  url "https://crates.io/api/v1/crates/kube-oxide/0.6.0/download"
  sha256 "3b3913848f85c41568d156466a8ad1a5218a4957e039514dbecb824a128ee42f"
  license "Apache-2.0"
  depends_on "rust" => :build
  def install
    system "cargo", "install", *std_cargo_args
    # One multicall binary (#86); the eight tool names are symlinks.
    %w[k9s-oxide k9so kubectl-oxide ko-ctl helm-oxide h-o krew-oxide k-o].each do |name|
      bin.install_symlink bin/"kube-oxide" => name
    end
  end
  test do
    assert_match "k9s-oxide", shell_output("#{bin}/k9s-oxide version")
    assert_match "k9s-oxide", shell_output("#{bin}/kube-oxide k9s version")
  end
end
