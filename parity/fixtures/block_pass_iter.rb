def fixture
  foo(&proc { 1 })
end

foo(&proc { 1 })
