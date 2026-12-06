# frozen_string_literal: true

require_relative "lib/flay_rs/version"

Gem::Specification.new do |spec|
  spec.name = "flay_rs"
  spec.version = FlayRs::VERSION
  spec.summary = "Flay #{FlayRs::FLAY_COMPAT} duplication analysis, computed in Rust from Prism's syntax tree"
  spec.description = <<~TEXT
    FlayRs reproduces Flay #{FlayRs::FLAY_COMPAT}'s structural hashes, masses, identical
    checks and node locations by building the same sexp tree in Rust.
  TEXT
  spec.authors = ["Eric Burns"]
  spec.homepage = "https://gloom.fm"
  spec.license = "MIT"
  spec.required_ruby_version = ">= 3.3"

  spec.files = Dir[
    "lib/**/*.rb",
    "ext/flay_rs/**/*.{rb,rs,toml}",
    "crates/flay-core/**/*.{rs,toml}",
    "crates/flay-cli/**/*.{rs,toml}",
    "Cargo.toml", "Cargo.lock",
    "README.md", "DIVERGENCES.md", "LICENSE", "THIRD_PARTY_NOTICES.md"
  ]
  spec.require_paths = ["lib"]
  spec.extensions = ["ext/flay_rs/extconf.rb"]

  spec.metadata["source_code_uri"] = "https://github.com/gloom-fm/flay-rs"
  spec.metadata["bug_tracker_uri"] = "https://github.com/gloom-fm/flay-rs/issues"
  spec.metadata["rubygems_mfa_required"] = "true"

  spec.add_dependency "rb_sys", "~> 0.9.130"
end
