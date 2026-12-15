# Homebrew formula. Binary tarball built 2026-12-14 (linux x86_64);
# publish the GitHub release manually (connector has no create-release),
# then this url/sha256 pair is live. Source-build fallback below.
class KubeOxide < Formula
  desc "Rust port of k9s: Kubernetes cluster TUI"
  homepage "https://github.com/sahilmgandhi/kube-oxide"
  url "https://github.com/sahilmgandhi/kube-oxide/releases/download/v0.1.0/kube-oxide_0.1.0_x86_64-unknown-linux-gnu.tar.gz"
  sha256 "7f3be53dbe68fa41fd9a160c27737e4fca07f85a44a325a2a0e802f7271e3018"
  license "Apache-2.0"
  depends_on "rust" => :build
  def install
    system "cargo", "install", *std_cargo_args
  end
  test do
    assert_match "kube-oxide", shell_output("#{bin}/kube-oxide version")
  end
end
