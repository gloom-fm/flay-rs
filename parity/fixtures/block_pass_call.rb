def fixture
  foo(&method(:bar)); foo(&a.b)
end

foo(&method(:bar)); foo(&a.b)
