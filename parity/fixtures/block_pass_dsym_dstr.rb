def fixture
  foo(&:"a#{b}"); foo(&"a#{b}")
end

foo(&:"a#{b}"); foo(&"a#{b}")
