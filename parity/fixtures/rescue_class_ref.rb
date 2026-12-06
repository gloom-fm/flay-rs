def fixture
  begin
    a
  rescue Foo, Bar => e
    b
  end
end

begin
  a
rescue Foo, Bar => e
  b
end
