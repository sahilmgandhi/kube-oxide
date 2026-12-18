# Homebrew formula: builds from the crates.io source archive.
class KubeOxide < Formula
  desc "k9s, kubectl, Helm, and Krew rewritten in Rust"
  homepage "https://www.sahilmgandhi.com/kube-oxide/"
  url "https://crates.io/api/v1/crates/kube-oxide/0.5.0/download"
  sha256 "e77ca7dbec009e3c293c3ddd73a346787b24afd43f731f198354f87852481c19"
  license "Apache-2.0"
  depends_on "rust" => :build
  def install
    system "cargo", "install", *std_cargo_args
  end
  test do
    assert_match "k9s-oxide", shell_output("#{bin}/k9s-oxide version")
  end
end
