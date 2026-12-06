def fixture
  begin
    a
  rescue Foo
    b
  rescue Bar => e
    c
  else
    d
  ensure
    e
  end
end

begin
  a
rescue Foo
  b
rescue Bar => e
  c
else
  d
ensure
  e
end
