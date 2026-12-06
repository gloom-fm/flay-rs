def fixture
  begin
    a
  rescue
    retry
  end
end

begin
  a
rescue
  retry
end
