def fixture
  foo(&:bar)
end

foo(&:bar)
