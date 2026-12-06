def fixture
  begin; a && b; end && c
end

begin; a && b; end && c
