def fixture
  begin
    a
  rescue *ERRORS => e
    b
  end
end

begin
  a
rescue *ERRORS => e
  b
end
