def fixture
  begin
    a
  rescue
    b
  end
end

begin
  a
rescue
  b
end
