def fixture
  foo(&@a); foo(&self); foo(&nil)
end

foo(&@a); foo(&self); foo(&nil)
