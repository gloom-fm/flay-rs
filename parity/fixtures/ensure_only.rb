def fixture
  begin
    a
  ensure
    b
  end
end

begin
  a
ensure
  b
end
