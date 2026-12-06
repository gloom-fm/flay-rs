def fixture
  begin
    a
    b
  rescue
    c
    d
  end
end

begin
  a
  b
rescue
  c
  d
end
