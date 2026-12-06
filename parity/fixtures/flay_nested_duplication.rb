def outer_one
  if ready?
    data.each do |row|
      process(row.id, row.value * 2, row.name.upcase)
      log("processed", row.id)
    end
  end
end

def outer_two
  unless ready?
    data.each do |row|
      process(row.id, row.value * 2, row.name.upcase)
      log("processed", row.id)
    end
  end
end
