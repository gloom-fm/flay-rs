# frozen_string_literal: true

require_relative "flay_rs/version"

# Precompiled gems ship one library per Ruby minor version.
begin
  require_relative "flay_rs/#{RUBY_VERSION[/\d+\.\d+/]}/flay_rs"
rescue LoadError
  require_relative "flay_rs/flay_rs"
end

# Flay 2.14.5's duplication analysis, computed in Rust from Prism's syntax
# tree.
#
# The extension defines FlayRs::Flay, which has the public API of ::Flay that
# tools such as RubyCritic use, and the FlayRs::Node, FlayRs::Flay::Item and
# FlayRs::Flay::Location structs its results are made of (see
# ext/flay_rs/src/lib.rs).
