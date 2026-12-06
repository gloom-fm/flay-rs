def fixture
  a.each { |(b, *c), (d, *)| b }
end

a.each { |(b, *c), (d, *)| b }
