def fixture
  foo(&(a ? b : c)); foo(&(a || b)); foo(&(a && b))
end

foo(&(a ? b : c)); foo(&(a || b)); foo(&(a && b))
