def fixture
  foo(&-> { 1 })
end

foo(&-> { 1 })
