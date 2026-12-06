def fixture
  foo(&{ a: 1 })
end

foo(&{ a: 1 })
