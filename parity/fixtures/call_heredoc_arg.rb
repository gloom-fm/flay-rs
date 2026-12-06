def fixture
  foo(<<~EOS)
    text #{bar}
  EOS
end

foo(<<~EOS)
  text #{bar}
EOS
