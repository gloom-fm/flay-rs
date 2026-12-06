def fixture
  a.each { foo(&it) }
end

a.each { foo(&it) }
