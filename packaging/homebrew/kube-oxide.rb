# Homebrew formula: builds from the crates.io source archive.
class KubeOxide < Formula
  desc "k9s, kubectl, Helm, and Krew rewritten in Rust"
  homepage "https://www.sahilmgandhi.com/kube-oxide/"
  url "https://crates.io/api/v1/crates/kube-oxide/1.7.0/download"
  sha256 "d61dfd78fd4fd567d4f373ae91a83c8b72e123b5bddc47a7fe11ea65a7e10e4b"
  license "Apache-2.0"
  depends_on "rust" => :build
  def install
    system "cargo", "install", *std_cargo_args
    # One multicall binary (#86); the eight tool names are symlinks.
    %w[k9s-oxide k9s-o kubectl-oxide ko-ctl helm-oxide h-o krew-oxide k-o].each do |name|
      bin.install_symlink bin/"kube-oxide" => name
    end
    man1.install Dir["man/*.1"] if Dir.exist?("man")
    bash_completion.install Dir["completions/bash/*"] if Dir.exist?("completions/bash")
    zsh_completion.install Dir["completions/zsh/*"] if Dir.exist?("completions/zsh")
    fish_completion.install Dir["completions/fish/*"] if Dir.exist?("completions/fish")
  end
  test do
    assert_match "k9s-oxide", shell_output("#{bin}/k9s-oxide version")
    assert_match "k9s-oxide", shell_output("#{bin}/kube-oxide k9s version")
  end
end
