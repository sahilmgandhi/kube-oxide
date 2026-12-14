# Homebrew formula. Binary tarball built 2026-12-14 (linux x86_64);
# publish the GitHub release manually (connector has no create-release),
# then this url/sha256 pair is live. Source-build fallback below.
class KubeOxide < Formula
  desc "Rust port of k9s: Kubernetes cluster TUI"
  homepage "https://github.com/sahilmgandhi/kube-oxide"
  url "https://github.com/sahilmgandhi/kube-oxide/releases/download/v0.1.0/kube-oxide_0.1.0_x86_64-unknown-linux-gnu.tar.gz"
  sha256 "737e67948dfac0c359e3b48cf6c34ecbd0fd00fa47917b52b9d863a48749038a"
  license "Apache-2.0"
  depends_on "rust" => :build
  def install
    system "cargo", "install", *std_cargo_args
  end
  test do
    assert_match "kube-oxide", shell_output("#{bin}/kube-oxide version")
  end
end
